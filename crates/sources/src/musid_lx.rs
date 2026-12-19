//! LX Music (洛雪音乐) custom JS audio-source runtime and script manager for Musid.
//!
//! Runs user-imported LX Music v2/v3 custom source scripts (`globalThis.lx`) inside a hardened
//! `node --permission` child process with filesystem read access restricted to the generated
//! runtime wrapper and the script directory, zero ambient environment leakage, and bounded
//! request timeouts.
//!
//! Node's permission model is the security boundary: it is what keeps a script from the files,
//! processes and network it was not granted. The `vm` context the wrapper builds is a
//! compatibility layer, not a sandbox: it is handed the host's `Buffer`, so a script can reach
//! the host `process` from there, and code generation (`eval`, `new Function`) stays available
//! because obfuscated scripts need it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write as _};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use md5_digest::{Digest, Md5};
use musid_dli::{
    AudioFormat, LyricDocument, LyricFormat, LyricLine, StreamInfo, StreamQuality, Track,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{SourceError, SourceResult};

const MANIFEST_VERSION: u32 = 1;
const MAX_SCRIPT_BYTES: usize = 10 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 8 * 1024;
/// Longest line read from an engine's stdout or stderr; a longer one means the script floods.
const MAX_LINE_BYTES: u64 = 16 * 1024 * 1024;
/// Protocol lines the stdout reader may queue while no request is reading them.
const MAX_QUEUED_LINES: usize = 256;
const INIT_TIMEOUT: Duration = Duration::from_secs(16);
const CALL_TIMEOUT: Duration = Duration::from_secs(16);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(20);
/// First bytes of every event line the wrapper writes; such a line is kept only for a waiting request.
const EVENT_LINE_PREFIX: &str = "{\"type\":\"event\"";
/// Compatibility runtime for the LX Music user API (`globalThis.lx`), adapted from VoiceFox's
/// battle-tested `wrapper.js` with CommonJS `module.exports` fallback support.
const LX_WRAPPER_JS: &str = r#"// Musid compatibility runtime for the LX Music custom source API (v2 / v3).
const fs = require('fs');
const http = require('http');
const https = require('https');
const crypto = require('crypto');
const zlib = require('zlib');
const vm = require('vm');
const { Console } = require('console');
const { URL, URLSearchParams } = require('url');

const protocolWrite = (value) => {
    try {
        fs.writeSync(1, JSON.stringify(value) + '\n');
    } catch (_) {}
};

globalThis.console = new Console({
    stdout: process.stderr,
    stderr: process.stderr,
});
globalThis.window = globalThis;
globalThis.self = globalThis;

const sourcePath = process.argv[2];
if (!sourcePath) {
    protocolWrite({ type: 'initError', error: 'no source script path provided' });
    process.exit(1);
}

let sourceCode = '';
try {
    sourceCode = fs.readFileSync(sourcePath, 'utf8');
} catch (error) {
    protocolWrite({ type: 'initError', error: `read source failed: ${error.message}` });
    process.exit(1);
}

function metadataValue(name) {
    const match = sourceCode.match(new RegExp(`@${name}\\s+([^\\r\\n*]+)`));
    return match ? match[1].trim() : '';
}

const currentScriptInfo = {
    name: metadataValue('name') || 'lx-source',
    description: metadataValue('description'),
    version: metadataValue('version'),
    author: metadataValue('author'),
    homepage: metadataValue('homepage') || metadataValue('repository'),
    rawScript: sourceCode,
};

const EVENT_NAMES = {
    request: 'request',
    inited: 'inited',
    updateAlert: 'updateAlert',
};
let requestHandler = null;
let initialized = false;
let showedUpdateAlert = false;

function normalizeHeaders(headers) {
    const normalized = {};
    for (const [key, value] of Object.entries(headers || {})) {
        if (value != null) normalized[key] = String(value);
    }
    return normalized;
}

function encodeFormData(formData, headers) {
    const boundary = `----musid-lx-${crypto.randomBytes(12).toString('hex')}`;
    const parts = [];
    for (const [key, value] of Object.entries(formData || {})) {
        parts.push(Buffer.from(
            `--${boundary}\r\nContent-Disposition: form-data; name="${key}"\r\n\r\n`
        ));
        parts.push(Buffer.isBuffer(value) ? value : Buffer.from(String(value)));
        parts.push(Buffer.from('\r\n'));
    }
    parts.push(Buffer.from(`--${boundary}--\r\n`));
    headers['Content-Type'] = `multipart/form-data; boundary=${boundary}`;
    return Buffer.concat(parts);
}

function encodeRequestBody(options, headers) {
    if (options.body != null) {
        if (Buffer.isBuffer(options.body) || typeof options.body === 'string') {
            return options.body;
        }
        const contentType = Object.entries(headers)
            .find(([key]) => key.toLowerCase() === 'content-type')?.[1] || '';
        if (contentType.includes('application/x-www-form-urlencoded')) {
            return new URLSearchParams(options.body).toString();
        }
        if (!contentType) headers['Content-Type'] = 'application/json';
        return JSON.stringify(options.body);
    }
    if (options.form != null) {
        headers['Content-Type'] = 'application/x-www-form-urlencoded';
        return new URLSearchParams(options.form).toString();
    }
    if (options.formData != null) {
        return encodeFormData(options.formData, headers);
    }
    return null;
}

function decodeResponse(buffer, encoding, callback) {
    switch ((encoding || '').toLowerCase()) {
        case 'gzip':
            zlib.gunzip(buffer, callback);
            break;
        case 'deflate':
            zlib.inflate(buffer, callback);
            break;
        case 'br':
            zlib.brotliDecompress(buffer, callback);
            break;
        default:
            callback(null, buffer);
            break;
    }
}

function lxRequest(url, options = {}, callback) {
    if (typeof options === 'function') {
        callback = options;
        options = {};
    }
    let activeRequest = null;
    let cancelled = false;
    const maxRedirects = Number.isInteger(options.follow_max) ? options.follow_max : 5;

    const perform = (target, redirectsLeft) => {
        if (cancelled) return;

        let parsed;
        try {
            parsed = new URL(target);
        } catch (error) {
            callback(error, null, null);
            return;
        }

        const headers = normalizeHeaders(options.headers);
        const body = encodeRequestBody(options, headers);
        if (body != null && !Object.keys(headers).some((key) => key.toLowerCase() === 'content-length')) {
            headers['Content-Length'] = Buffer.byteLength(body);
        }

        const transport = parsed.protocol === 'https:' ? https : http;
        activeRequest = transport.request(parsed, {
            method: String(options.method || 'GET').toUpperCase(),
            headers,
        }, (response) => {
            const statusCode = response.statusCode || 0;
            const location = response.headers.location;
            if (location && statusCode >= 300 && statusCode < 400 && redirectsLeft > 0) {
                response.resume();
                perform(new URL(location, parsed).toString(), redirectsLeft - 1);
                return;
            }

            const chunks = [];
            response.on('data', (chunk) => chunks.push(Buffer.from(chunk)));
            response.on('end', () => {
                const raw = Buffer.concat(chunks);
                decodeResponse(raw, response.headers['content-encoding'], (error, decoded) => {
                    if (error) {
                        callback(error, null, null);
                        return;
                    }

                    const text = decoded.toString();
                    let parsedBody = text;
                    try {
                        parsedBody = JSON.parse(text);
                    } catch (_) {}

                    const result = {
                        statusCode,
                        statusMessage: response.statusMessage || '',
                        headers: response.headers,
                        bytes: decoded.length,
                        raw: decoded,
                        body: parsedBody,
                    };
                    callback(null, result, parsedBody);
                });
            });
        });

        const timeout = Math.min(
            Math.max(Number(options.timeout) || 15000, 1),
            60000,
        );
        activeRequest.setTimeout(timeout, () => {
            activeRequest.destroy(new Error('request timeout'));
        });
        activeRequest.on('error', (error) => {
            if (!cancelled) callback(error, null, null);
        });
        if (body != null) activeRequest.write(body);
        activeRequest.end();
    };

    perform(url, maxRedirects);
    return () => {
        cancelled = true;
        if (activeRequest && !activeRequest.destroyed) activeRequest.destroy();
        activeRequest = null;
    };
}

const initTimer = setTimeout(() => {
    if (!initialized) {
        protocolWrite({ type: 'initError', error: 'source initialization timed out' });
    }
}, 15000);

globalThis.lx = {
    EVENT_NAMES,
    request: lxRequest,
    send(eventName, data) {
        if (!Object.values(EVENT_NAMES).includes(eventName)) {
            return Promise.reject(new Error(`unsupported event: ${eventName}`));
        }
        if (eventName === EVENT_NAMES.inited) {
            if (initialized) return Promise.reject(new Error('script is inited'));
            initialized = true;
            clearTimeout(initTimer);
        } else if (eventName === EVENT_NAMES.updateAlert) {
            if (showedUpdateAlert) {
                return Promise.reject(new Error('update alert can only be sent once'));
            }
            showedUpdateAlert = true;
        }
        protocolWrite({ type: 'event', event: eventName, data });
        return Promise.resolve();
    },
    on(eventName, handler) {
        if (eventName !== EVENT_NAMES.request) {
            return Promise.reject(new Error(`unsupported event: ${eventName}`));
        }
        requestHandler = handler;
        return Promise.resolve();
    },
    utils: {
        crypto: {
            aesEncrypt(buffer, mode, key, iv) {
                const buf = Buffer.isBuffer(buffer) ? buffer : Buffer.from(String(buffer));
                const keyBuf = Buffer.isBuffer(key) ? key : Buffer.from(String(key));
                const ivBuf = iv ? (Buffer.isBuffer(iv) ? iv : Buffer.from(String(iv))) : Buffer.alloc(0);
                const normalizedMode = String(mode || '').toLowerCase().includes('-')
                    ? String(mode).toLowerCase()
                    : `aes-${keyBuf.length * 8}-${String(mode || 'cbc').toLowerCase()}`;
                const cipher = crypto.createCipheriv(normalizedMode, keyBuf, ivBuf);
                return Buffer.concat([cipher.update(buf), cipher.final()]);
            },
            rsaEncrypt(buffer, key) {
                const buf = Buffer.isBuffer(buffer) ? buffer : Buffer.from(String(buffer));
                const padded = buf.length < 128
                    ? Buffer.concat([Buffer.alloc(128 - buf.length), buf])
                    : buf;
                return crypto.publicEncrypt({
                    key,
                    padding: crypto.constants.RSA_NO_PADDING,
                }, padded);
            },
            randomBytes(size) {
                return crypto.randomBytes(size);
            },
            md5(value) {
                return crypto.createHash('md5').update(value).digest('hex');
            },
        },
        buffer: {
            from(...args) {
                return Buffer.from(...args);
            },
            bufToString(buffer, format) {
                return Buffer.from(buffer, 'binary').toString(format);
            },
        },
        zlib: {
            inflate(buffer) {
                return new Promise((resolve, reject) => {
                    zlib.inflate(buffer, (error, data) => {
                        if (error) reject(error);
                        else resolve(data);
                    });
                });
            },
            deflate(data) {
                return new Promise((resolve, reject) => {
                    zlib.deflate(data, (error, buffer) => {
                        if (error) reject(error);
                        else resolve(buffer);
                    });
                });
            },
        },
    },
    currentScriptInfo,
    version: '2.0.0',
    env: 'desktop',
};

function sendResult(id, result) {
    protocolWrite({ id, result });
}

function sendError(id, error) {
    protocolWrite({ id, error: error?.message || String(error) });
}

function handleCall(command) {
    if (!requestHandler) {
        sendError(command.id, 'no request handler registered');
        return;
    }

    const timeoutMs = 15000;
    let timer;
    const request = Promise.resolve().then(() => requestHandler({
        action: command.action,
        source: command.source,
        info: command.info || {},
    }));
    const timeout = new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`source request timed out (${timeoutMs / 1000}s)`)), timeoutMs);
    });

    Promise.race([request, timeout]).then(
        (value) => sendResult(command.id, value),
        (error) => sendError(command.id, error),
    ).finally(() => clearTimeout(timer));
}

let inputBuffer = '';
process.stdin.on('data', (data) => {
    inputBuffer += data.toString();
    const lines = inputBuffer.split('\n');
    inputBuffer = lines.pop();
    for (const line of lines) {
        if (!line.trim()) continue;
        try {
            const command = JSON.parse(line);
            if (command.type === 'call') {
                handleCall(command);
            } else if (command.type === 'ping') {
                protocolWrite({ type: 'pong', id: command.id });
            }
        } catch (error) {
            console.error(error);
        }
    }
});
process.stdin.on('end', () => process.exit(0));

process.on('uncaughtException', (error) => {
    if (!initialized) protocolWrite({ type: 'initError', error: error.message });
    else console.error(error);
});
process.on('unhandledRejection', (error) => {
    const message = error?.message || String(error);
    if (!initialized) protocolWrite({ type: 'initError', error: message });
    else console.error(error);
});

try {
    const moduleObj = { exports: {} };
    const sandbox = {
        lx: globalThis.lx,
        console: globalThis.console,
        module: moduleObj,
        exports: moduleObj.exports,
        Buffer,
        URL,
        URLSearchParams,
        TextEncoder,
        TextDecoder,
        Uint8Array,
        ArrayBuffer,
        Promise,
        setTimeout,
        clearTimeout,
        setInterval,
        clearInterval,
        setImmediate,
        clearImmediate,
        atob: globalThis.atob,
        btoa: globalThis.btoa,
    };
    sandbox.window = sandbox;
    sandbox.self = sandbox;
    sandbox.globalThis = sandbox;
    // No codeGeneration restriction: the context is handed the host's Buffer, so a script can
    // reach `process` from there anyway, and the restriction only broke obfuscated scripts that
    // call eval / new Function. Node's permission model is the boundary, this context is not.
    vm.createContext(sandbox);
    vm.runInContext(sourceCode, sandbox, {
        filename: sourcePath,
        displayErrors: true,
    });
    if (!initialized && !requestHandler && moduleObj.exports && typeof moduleObj.exports.musicUrl === 'function') {
        const exported = moduleObj.exports;
        requestHandler = async ({ action, info }) => {
            const songId = info?.musicInfo?.songmid || info?.musicInfo?.hash || info?.musicInfo?.copyrightId || info?.songId || '';
            if (action === 'musicUrl') {
                return await exported.musicUrl(songId, info?.type || '320k', info?.musicInfo);
            }
            if (action === 'lyric' && typeof exported.lyric === 'function') {
                return await exported.lyric(songId, info?.musicInfo);
            }
            throw new Error(`unsupported action: ${action}`);
        };
        const qualities = ['128k', '320k', 'flac', 'flac24bit'];
        const actions = typeof exported.lyric === 'function' ? ['musicUrl', 'lyric'] : ['musicUrl'];
        const sources = {};
        for (const key of ['wy', 'tx', 'kg', 'kw', 'mg']) {
            sources[key] = { name: key, type: 'music', actions, qualitys: qualities };
        }
        globalThis.lx.send(EVENT_NAMES.inited, { status: true, sources });
    }
} catch (error) {
    protocolWrite({ type: 'initError', error: `load source failed: ${error.message}` });
}

if (initialized) clearTimeout(initTimer);
"#;

/// User-facing descriptor of one configured LX Music custom source script.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidLxScriptInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub origin: String,
    pub enabled: bool,
    pub platforms: Vec<String>,
    pub qualities: Vec<String>,
    pub last_error: Option<String>,
}

/// Snapshot of Musid's LX Music custom source configuration and runtime status.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct MusidLxState {
    pub prefer_lx: bool,
    pub node_available: bool,
    pub voicefox_importable: u32,
    pub scripts: Vec<MusidLxScriptInfo>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredLxManifest {
    #[serde(default = "default_manifest_version")]
    version: u32,
    #[serde(default = "default_prefer_lx")]
    prefer_lx: bool,
    #[serde(default)]
    scripts: Vec<StoredLxScript>,
}

const fn default_manifest_version() -> u32 {
    MANIFEST_VERSION
}

/// Custom sources are opt-in: a fresh install asks the built-in providers first.
const fn default_prefer_lx() -> bool {
    false
}

/// The manifest of an installation that has none yet.
fn fresh_manifest() -> StoredLxManifest {
    StoredLxManifest {
        version: MANIFEST_VERSION,
        prefer_lx: default_prefer_lx(),
        scripts: Vec::new(),
    }
}

/// Reads the manifest at `path`. One that does not parse is moved aside as `<path>.corrupt` for
/// inspection instead of being silently replaced by the empty one that stands in for it.
fn load_manifest(path: &Path) -> StoredLxManifest {
    let Ok(bytes) = std::fs::read(path) else {
        return fresh_manifest();
    };
    let manifest = match serde_json::from_slice::<StoredLxManifest>(&bytes) {
        Ok(manifest) => manifest,
        Err(error) => {
            let mut corrupt = path.as_os_str().to_owned();
            corrupt.push(".corrupt");
            let corrupt = PathBuf::from(corrupt);
            tracing::warn!(
                path = %path.display(),
                kept = %corrupt.display(),
                %error,
                "LX source manifest does not parse; it is kept beside the new one"
            );
            let _ = std::fs::remove_file(&corrupt);
            let _ = std::fs::rename(path, &corrupt);
            return fresh_manifest();
        }
    };
    manifest
}

/// Replaces `target` with `bytes` through a temporary file in the same directory, so a reader
/// never sees a half-written file.
fn persist_via_tempfile(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = tempfile::NamedTempFile::new_in(target.parent().unwrap_or(Path::new("")))
        .map_err(|e| format!("could not create a temporary file: {e}"))?;
    tmp.write_all(bytes)
        .map_err(|e| format!("could not write the temporary file: {e}"))?;
    tmp.persist(target).map_err(|e| e.to_string()).map(|_| ())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredLxScript {
    id: String,
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    description: String,
    origin: String,
    #[serde(default = "default_enabled")]
    enabled: bool,
    #[serde(default)]
    platforms: Vec<String>,
    #[serde(default)]
    qualities: Vec<String>,
    #[serde(default)]
    last_error: Option<String>,
}

const fn default_enabled() -> bool {
    true
}

impl StoredLxScript {
    fn to_info(&self) -> MusidLxScriptInfo {
        MusidLxScriptInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            author: self.author.clone(),
            description: self.description.clone(),
            origin: self.origin.clone(),
            enabled: self.enabled,
            platforms: self.platforms.clone(),
            qualities: self.qualities.clone(),
            last_error: self.last_error.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ScriptMetadata {
    name: String,
    version: String,
    author: String,
    description: String,
}

fn parse_script_metadata(code: &str, fallback_name: &str) -> ScriptMetadata {
    let mut meta = ScriptMetadata::default();
    for line in code.lines().take(120) {
        let trimmed = line.trim().trim_start_matches(['/', '*', '!']).trim();
        if let Some(rest) = trimmed.strip_prefix("@name")
            && meta.name.is_empty()
        {
            meta.name = rest.trim().to_owned();
        } else if let Some(rest) = trimmed.strip_prefix("@version")
            && meta.version.is_empty()
        {
            meta.version = rest.trim().to_owned();
        } else if let Some(rest) = trimmed.strip_prefix("@author")
            && meta.author.is_empty()
        {
            meta.author = rest.trim().to_owned();
        } else if let Some(rest) = trimmed.strip_prefix("@description")
            && meta.description.is_empty()
        {
            meta.description = rest.trim().to_owned();
        }
    }
    if meta.name.is_empty() {
        meta.name = fallback_name.to_owned();
    }
    meta
}

fn fallback_script_name(origin: &str) -> String {
    let trimmed = origin.trim().trim_end_matches('/');
    let tail = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("lx-source")
        .split('?')
        .next()
        .unwrap_or("lx-source")
        .trim_end_matches(".js");
    if tail.is_empty() || tail.eq_ignore_ascii_case("latest") {
        let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() >= 2 {
            let parent = parts[parts.len() - 2];
            if !parent.is_empty() && !parent.contains('.') {
                return parent.to_owned();
            }
        }
    }
    if tail.is_empty() {
        "lx-source".to_owned()
    } else {
        tail.to_owned()
    }
}

/// The MD5 of `bytes` in lowercase hex.
fn md5_hex(bytes: &[u8]) -> String {
    Md5::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn script_id_for_origin(origin: &str) -> String {
    md5_hex(origin.trim().as_bytes())
}

/// Maps a compiled-in musid provider ID to its LX Music platform code.
pub(crate) fn lx_platform_of(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "netease" => Some("wy"),
        "qqmusic" => Some("tx"),
        "kugou" => Some("kg"),
        "kuwo" => Some("kw"),
        "migu" => Some("mg"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
struct NodeCapabilities {
    available: bool,
    /// The name the installed Node gives its permission model flag.
    permission_flag: &'static str,
    supports_allow_net: bool,
}

/// Whether `node` starts with these arguments and exits cleanly.
fn node_accepts(args: &[&str]) -> bool {
    Command::new("node")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn node_capabilities() -> NodeCapabilities {
    static CAPS: OnceLock<NodeCapabilities> = OnceLock::new();
    *CAPS.get_or_init(|| {
        // Node 20 and Node 22 before 22.13 only know the flag under its experimental name. The
        // stable name is tried first, so that a current Node is not run with a warning to print.
        const FLAGS: [&str; 2] = ["--permission", "--experimental-permission"];
        let Some(permission_flag) = FLAGS
            .into_iter()
            .find(|flag| node_accepts(&[flag, "-e", "process.exit(0)"]))
        else {
            return NodeCapabilities {
                available: false,
                permission_flag: FLAGS[0],
                supports_allow_net: false,
            };
        };
        let supports_allow_net =
            node_accepts(&[permission_flag, "--allow-net", "-e", "process.exit(0)"]);
        NodeCapabilities {
            available: true,
            permission_flag,
            supports_allow_net,
        }
    })
}

fn child_env_keys() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            "PATH",
            // Windows reads its environment case-insensitively, so each name is spelled once.
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ]
    }
    #[cfg(not(windows))]
    {
        &[
            "PATH",
            "HOME",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ]
    }
}

fn permission_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    resolved.to_string_lossy().into_owned()
}

fn permission_dir_prefix(dir: &Path) -> String {
    let mut text = permission_path(dir);
    if !text.ends_with(std::path::MAIN_SEPARATOR) {
        text.push(std::path::MAIN_SEPARATOR);
    }
    text
}

/// Capabilities reported by a script's `EVENT_NAMES.inited` payload.
#[derive(Clone, Debug, Default)]
struct InitedCapabilities {
    /// Map of LX platform (`wy`, `tx`, `kg`, `kw`, `mg`) -> `(actions, qualities)`.
    sources: BTreeMap<String, (Vec<String>, Vec<String>)>,
}

impl InitedCapabilities {
    fn from_init_data(data: &Value) -> Result<Self, String> {
        let obj = data
            .get("sources")
            .and_then(Value::as_object)
            .ok_or_else(|| "script did not declare any sources in inited event".to_owned())?;
        if obj.is_empty() {
            return Err("script declared an empty sources table".to_owned());
        }
        let mut sources = BTreeMap::new();
        for (platform, entry) in obj {
            let actions: Vec<String> = entry
                .get("actions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let qualities: Vec<String> = entry
                .get("qualitys")
                .or_else(|| entry.get("qualities"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if !actions.is_empty() {
                sources.insert(platform.clone(), (actions, qualities));
            }
        }
        if sources.is_empty() {
            return Err("script declared no playable actions".to_owned());
        }
        Ok(Self { sources })
    }

    fn platform_list(&self) -> Vec<String> {
        const ORDER: &[&str] = &["wy", "tx", "kg", "kw", "mg"];
        let mut list = Vec::new();
        for &known in ORDER {
            if self.sources.contains_key(known) {
                list.push(known.to_owned());
            }
        }
        for key in self.sources.keys() {
            if !ORDER.contains(&key.as_str()) {
                list.push(key.clone());
            }
        }
        list
    }

    /// Every tier the script declares, best last, in the order the UI lists them.
    fn quality_union(&self) -> Vec<String> {
        const ORDER: &[&str] = &[
            "128k",
            "192k",
            "320k",
            "flac",
            "24bit",
            "flac24bit",
            "hires",
            "atmos",
            "master",
            "spatial",
        ];
        let mut out = Vec::new();
        for &known in ORDER {
            if self
                .sources
                .values()
                .any(|(_, qs)| qs.iter().any(|q| q == known))
            {
                out.push(known.to_owned());
            }
        }
        out
    }

    fn supports_action(&self, platform: &str, action: &str) -> bool {
        self.sources
            .get(platform)
            .is_some_and(|(actions, _)| actions.iter().any(|a| a == action))
    }

    fn qualities_for(&self, platform: &str) -> &[String] {
        self.sources
            .get(platform)
            .map_or(&[], |(_, qualities)| qualities.as_slice())
    }
}

/// Why the stdout reader of an engine stopped serving it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OutputOverflow {
    /// A single line was longer than `MAX_LINE_BYTES`.
    LineTooLong,
    /// `MAX_QUEUED_LINES` lines were waiting and no request was reading them.
    QueueFull,
}

impl OutputOverflow {
    fn reason(self) -> &'static str {
        match self {
            Self::LineTooLong => "a line on its stdout was longer than 16 MiB",
            Self::QueueFull => {
                "more than 256 lines were waiting on its stdout with no request reading them"
            }
        }
    }
}

/// Reads the protocol lines of an engine's stdout into `tx` until stdout closes.
///
/// Returns the reason the engine wrote more than it may, in which case its process is killed: a
/// line over `MAX_LINE_BYTES`, or a full queue, which only happens when nobody reads. `event`
/// lines are dropped unless a request waits, since only a waiting request can take them.
fn pump_engine_output(
    stdout: impl Read,
    tx: &SyncSender<String>,
    waiting: &AtomicBool,
) -> Result<(), OutputOverflow> {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let read = match (&mut reader).take(MAX_LINE_BYTES + 1).read_line(&mut line) {
            Ok(read) => read,
            Err(_) => return Ok(()),
        };
        if read == 0 {
            return Ok(());
        }
        // The limit leaves room for the newline, so a line of exactly the cap still passes.
        if read as u64 > MAX_LINE_BYTES && !line.ends_with('\n') {
            return Err(OutputOverflow::LineTooLong);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(EVENT_LINE_PREFIX) && !waiting.load(Ordering::SeqCst) {
            continue;
        }
        match tx.try_send(trimmed.to_owned()) {
            Ok(()) => {}
            Err(TrySendError::Disconnected(_)) => return Ok(()),
            Err(TrySendError::Full(_)) => return Err(OutputOverflow::QueueFull),
        }
    }
}

/// Keeps the last `STDERR_TAIL_BYTES` of an engine's stderr in `tail`, where the reason it died is.
fn pump_engine_stderr(stderr: impl Read, tail: Arc<Mutex<String>>) {
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    let mut kept: Vec<u8> = Vec::with_capacity(STDERR_TAIL_BYTES);
    loop {
        line.clear();
        // Capped reads: a run without a newline would otherwise grow without bound.
        let Ok(read) = (&mut reader).take(MAX_LINE_BYTES).read_line(&mut line) else {
            break;
        };
        if read == 0 {
            break;
        }
        kept.extend_from_slice(line.as_bytes());
        if kept.len() > STDERR_TAIL_BYTES {
            let overflow = kept.len() - STDERR_TAIL_BYTES;
            kept.drain(..overflow);
        }
        *tail.lock() = String::from_utf8_lossy(&kept).trim().to_owned();
    }
}

/// Marks an engine as having a request waiting on stdout for as long as it lives.
struct WaitingGuard(Arc<AtomicBool>);

impl WaitingGuard {
    fn arm(waiting: &Arc<AtomicBool>) -> Self {
        waiting.store(true, Ordering::SeqCst);
        Self(Arc::clone(waiting))
    }
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Stops an engine's child for good: killed and waited for here, so it leaves no zombie behind
/// when no request comes to its engine again.
fn kill_and_reap(child: &Mutex<Option<Child>>) {
    if let Some(mut child) = child.lock().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Supervised Node.js child process hosting one LX Music custom source script.
struct LxNodeEngine {
    child: Arc<Mutex<Option<Child>>>,
    stdin: Mutex<Option<ChildStdin>>,
    output_rx: Mutex<Receiver<String>>,
    /// Set while a request waits on stdout; the reader drops `event` lines the rest of the time.
    waiting: Arc<AtomicBool>,
    /// Why the reader stopped serving this engine, once it wrote more than it may.
    overflow: Arc<Mutex<Option<String>>>,
    req_id: AtomicU64,
    capabilities: InitedCapabilities,
    pending_init: Mutex<Option<Result<InitedCapabilities, String>>>,
    stderr_tail: Arc<Mutex<String>>,
    orphan_responses: Mutex<HashMap<u64, Value>>,
}

impl LxNodeEngine {
    fn spawn(script_path: &Path, runtime_dir: &Path) -> Result<Self, String> {
        let caps = node_capabilities();
        if !caps.available {
            return Err(
                "Node.js (>= 20 with --permission) was not found; install Node.js to run LX custom sources"
                    .to_owned(),
            );
        }
        // Node takes `*` in an `--allow-fs-read` value for a wildcard: a path that holds one
        // would grant more than this one file or folder.
        if [script_path, runtime_dir]
            .iter()
            .any(|path| path.to_string_lossy().contains('*'))
        {
            return Err(
                "the script or the LX runtime folder has a `*` in its path, which Node's permission flags cannot name"
                    .to_owned(),
            );
        }
        std::fs::create_dir_all(runtime_dir)
            .map_err(|e| format!("could not create LX runtime directory: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(runtime_dir, std::fs::Permissions::from_mode(0o700));
        }
        let wrapper_path = runtime_dir.join("lx_wrapper.js");
        let existing_matches =
            std::fs::read(&wrapper_path).is_ok_and(|bytes| bytes == LX_WRAPPER_JS.as_bytes());
        if !existing_matches {
            if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(runtime_dir)
                && tmp.write_all(LX_WRAPPER_JS.as_bytes()).is_ok()
            {
                let _ = tmp.persist(&wrapper_path);
            } else {
                std::fs::write(&wrapper_path, LX_WRAPPER_JS)
                    .map_err(|e| format!("could not write LX runtime wrapper: {e}"))?;
            }
        }

        let mut command = Command::new("node");
        command.env_clear();
        for key in child_env_keys() {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command.arg(caps.permission_flag);
        if caps.supports_allow_net {
            command.arg("--allow-net");
        }
        command
            .arg(format!(
                "--allow-fs-read={}",
                permission_path(&wrapper_path)
            ))
            .arg(format!("--allow-fs-read={}", permission_path(script_path)))
            .arg("--disable-proto=throw");
        if let Some(parent) = script_path.parent() {
            command.arg(format!("--allow-fs-read={}", permission_dir_prefix(parent)));
        }
        let mut child = command
            .arg(&wrapper_path)
            .arg(script_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn Node.js: {e}"))?;

        let stdin = child.stdin.take().ok_or("Node.js stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("Node.js stdout unavailable")?;
        let stderr = child.stderr.take().ok_or("Node.js stderr unavailable")?;
        let child = Arc::new(Mutex::new(Some(child)));

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        {
            let stderr_tail = Arc::clone(&stderr_tail);
            let _ = std::thread::Builder::new()
                .name("musid-lx-stderr".into())
                .spawn(move || pump_engine_stderr(stderr, stderr_tail));
        }

        let (tx, rx) = sync_channel(MAX_QUEUED_LINES);
        let waiting = Arc::new(AtomicBool::new(false));
        let overflow = Arc::new(Mutex::new(None));
        {
            let waiting = Arc::clone(&waiting);
            let overflow = Arc::clone(&overflow);
            let child = Arc::clone(&child);
            let _ = std::thread::Builder::new()
                .name("musid-lx-stdout".into())
                .spawn(move || {
                    if let Err(why) = pump_engine_output(stdout, &tx, &waiting) {
                        // Nothing reads the queue any more: stop the engine before it grows further.
                        *overflow.lock() = Some(why.reason().to_owned());
                        kill_and_reap(&child);
                    }
                });
        }

        let mut engine = Self {
            child,
            stdin: Mutex::new(Some(stdin)),
            output_rx: Mutex::new(rx),
            waiting,
            overflow,
            req_id: AtomicU64::new(1),
            capabilities: InitedCapabilities::default(),
            pending_init: Mutex::new(None),
            stderr_tail,
            orphan_responses: Mutex::new(HashMap::new()),
        };

        engine.ping()?;
        engine.capabilities = engine.wait_initialized()?;
        Ok(engine)
    }

    fn diagnostics(&self) -> String {
        let tail = self.stderr_tail.lock().clone();
        if tail.is_empty() {
            String::new()
        } else {
            format!(" ({tail})")
        }
    }

    fn send_json(&self, payload: &Value) -> Result<(), String> {
        let mut line =
            serde_json::to_string(payload).map_err(|e| format!("serialize error: {e}"))?;
        line.push('\n');
        let mut guard = self.stdin.lock();
        let stdin = guard
            .as_mut()
            .ok_or_else(|| "JS engine stdin closed".to_owned())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("failed writing to JS engine: {e}{}", self.diagnostics()))
    }

    fn recv_line(&self, deadline: Instant, context: &str) -> Result<String, String> {
        let now = Instant::now();
        let remaining = deadline
            .checked_duration_since(now)
            .ok_or_else(|| format!("{context}: timed out{}", self.diagnostics()))?;
        let rx = self.output_rx.lock();
        match rx.recv_timeout(remaining) {
            Ok(line) => Ok(line),
            Err(RecvTimeoutError::Timeout) => {
                Err(format!("{context}: timed out{}", self.diagnostics()))
            }
            Err(RecvTimeoutError::Disconnected) => {
                // A reader that gave up drops its sender: the engine was killed for flooding.
                let reason = match self.overflow.lock().clone() {
                    Some(why) => format!("JS engine killed ({why})"),
                    None => format!("JS engine exited ({})", self.exit_status()),
                };
                Err(format!("{context}: {reason}{}", self.diagnostics()))
            }
        }
    }

    /// How the child ended: its exit status once it has one. The pipes close just before a
    /// process ends, so for a moment it is asked again before it counts as still running.
    fn exit_status(&self) -> String {
        let mut child = self.child.lock();
        let Some(child) = child.as_mut() else {
            return "no exit status: it was already reaped".into();
        };
        for _ in 0..20 {
            match child.try_wait() {
                Ok(Some(status)) => return status.to_string(),
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(error) => return format!("no exit status ({error})"),
            }
        }
        "no exit status yet: it is still running".into()
    }

    fn ping(&self) -> Result<(), String> {
        let _waiting = WaitingGuard::arm(&self.waiting);
        let id = self.req_id.fetch_add(1, Ordering::SeqCst);
        self.send_json(&json!({ "type": "ping", "id": id }))?;
        let _ = self.wait_response(id, Duration::from_secs(5))?;
        Ok(())
    }

    fn wait_initialized(&self) -> Result<InitedCapabilities, String> {
        if let Some(early) = self.pending_init.lock().take() {
            return early;
        }
        let _waiting = WaitingGuard::arm(&self.waiting);
        let deadline = Instant::now() + INIT_TIMEOUT;
        loop {
            let line = self.recv_line(deadline, "LX source init")?;
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if msg["type"].as_str() == Some("initError") {
                let err = msg["error"].as_str().unwrap_or("unknown init error");
                return Err(format!("{err}{}", self.diagnostics()));
            }
            if msg["type"].as_str() == Some("event") && msg["event"].as_str() == Some("inited") {
                return InitedCapabilities::from_init_data(&msg["data"]);
            }
        }
    }

    fn wait_response(&self, expected_id: u64, timeout: Duration) -> Result<Value, String> {
        if let Some(cached) = self.orphan_responses.lock().remove(&expected_id) {
            return decode_call_response(cached);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let line = self.recv_line(deadline, "LX source request")?;
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if msg["type"].as_str() == Some("initError") {
                let err = msg["error"].as_str().unwrap_or("unknown init error");
                *self.pending_init.lock() = Some(Err(format!("{err}{}", self.diagnostics())));
                continue;
            }
            if msg["type"].as_str() == Some("event") && msg["event"].as_str() == Some("inited") {
                *self.pending_init.lock() = Some(InitedCapabilities::from_init_data(&msg["data"]));
                continue;
            }
            if msg["type"].as_str() == Some("pong") && msg["id"].as_u64() == Some(expected_id) {
                return Ok(Value::Null);
            }
            if let Some(id) = msg["id"].as_u64() {
                if id == expected_id {
                    return decode_call_response(msg);
                }
                self.orphan_responses.lock().insert(id, msg);
            }
        }
    }

    fn call_action(&self, action: &str, source: &str, info: &Value) -> Result<Value, String> {
        let _waiting = WaitingGuard::arm(&self.waiting);
        let id = self.req_id.fetch_add(1, Ordering::SeqCst);
        self.send_json(&json!({
            "type": "call",
            "id": id,
            "action": action,
            "source": source,
            "info": info,
        }))?;
        self.wait_response(id, CALL_TIMEOUT)
    }

    /// Stops the child without holding up the caller: it is killed here and waited for on a
    /// short-lived thread, so it is still reaped.
    fn shutdown(&self) {
        *self.stdin.lock() = None;
        let Some(mut child) = self.child.lock().take() else {
            return;
        };
        let _ = child.kill();
        let owned = Arc::new(Mutex::new(Some(child)));
        let reaper = Arc::clone(&owned);
        let spawned = std::thread::Builder::new()
            .name("musid-lx-reaper".into())
            .spawn(move || {
                if let Some(mut child) = reaper.lock().take() {
                    let _ = child.wait();
                }
            });
        if spawned.is_err()
            && let Some(mut child) = owned.lock().take()
        {
            let _ = child.wait();
        }
    }
}

impl Drop for LxNodeEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn decode_call_response(msg: Value) -> Result<Value, String> {
    if let Some(err) = msg.get("error").and_then(Value::as_str) {
        return Err(err.to_owned());
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}

fn is_engine_transport_failure(message: &str) -> bool {
    [
        "JS engine",
        "timed out",
        "stdin",
        "no request handler",
        "exited",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// Persistent manager for all imported LX Music custom source scripts and their live Node engines.
pub(crate) struct LxSourceManager {
    storage_dir: Option<PathBuf>,
    runtime_dir: PathBuf,
    manifest: Mutex<StoredLxManifest>,
    /// Scripts whose engine failed to start or was killed. Resolves skip them instead of paying
    /// the start-up timeout on every play, until the user reloads, toggles or re-imports them.
    suspended: Mutex<HashSet<String>>,
    engines: Mutex<HashMap<String, Arc<Mutex<LxNodeEngine>>>>,
    http: reqwest::Client,
}

/// What starting the staged copy of a script led to.
enum Probe {
    /// The engine is up and stays as the script's engine.
    Running(LxNodeEngine),
    /// The script did not start; it is stored with this error for a later reload.
    Failed(String),
}

/// Saves `code` as `target` after starting it once from a staged copy in the same directory.
///
/// The staged copy gets the directory grant the installed file will have, so a script that reads
/// sibling files behaves as it will after the install. With `protect`, a copy that does not start
/// is removed and `target` is left untouched; otherwise `target` is replaced whichever way the
/// start went.
fn stage_and_probe(
    scripts_dir: &Path,
    target: &Path,
    code: Vec<u8>,
    runtime_dir: &Path,
    protect: bool,
) -> SourceResult<Probe> {
    std::fs::create_dir_all(scripts_dir)
        .map_err(|e| SourceError::InvalidConfig(format!("cannot create scripts dir: {e}")))?;
    let mut staged = tempfile::NamedTempFile::new_in(scripts_dir)
        .map_err(|e| SourceError::InvalidConfig(format!("cannot stage LX script: {e}")))?;
    staged
        .write_all(&code)
        .map_err(|e| SourceError::InvalidConfig(format!("cannot stage LX script: {e}")))?;
    let probe = LxNodeEngine::spawn(staged.path(), runtime_dir);
    if protect && let Err(error) = &probe {
        // `staged` is deleted when dropped, so the installed file is never touched.
        return Err(SourceError::InvalidConfig(format!(
            "the new script did not initialize, the previous version was kept: {error}"
        )));
    }
    if let Err(error) = staged.persist(target) {
        tracing::warn!(
            path = %target.display(),
            %error,
            "could not move the staged LX script into place; writing it directly"
        );
        std::fs::write(target, &code)
            .map_err(|e| SourceError::InvalidConfig(format!("cannot save LX script: {e}")))?;
    }
    match probe {
        Ok(engine) => Ok(Probe::Running(engine)),
        Err(error) => Ok(Probe::Failed(error)),
    }
}

/// Who asked for a script by URL, which decides where the URL may lead.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Importer {
    /// The app's own user, at the GTK window or on the Android device: their network is
    /// theirs, so a script may be hosted on it.
    User,
    /// A client of the web controller: nothing on this machine or its local network is fetched.
    RemoteClient,
}

/// Parses a script URL, taking only plain http(s) with a host.
fn script_url(input: &str) -> SourceResult<url::Url> {
    let url = url::Url::parse(input).map_err(|_| {
        SourceError::InvalidConfig(format!(
            "{input} is not a URL; enter an http:// or https:// script URL"
        ))
    })?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(SourceError::InvalidConfig(
            "Script URL must start with https:// or http://; a local script is imported with the file chooser"
                .into(),
        ));
    }
    Ok(url)
}

/// Whether an address belongs to this machine or its local network: loopback, private,
/// link-local or unspecified, along with the other ranges no public host is reached on.
fn is_local_address(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_documentation()
                || octets[0] == 0
                || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        }
        IpAddr::V6(ip) => {
            ip.is_unique_local()
                || ip.is_unicast_link_local()
                || ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
        }
    }
}

/// Resolves the host of `url` and refuses one on this machine or its local network, so a client
/// cannot make Musid fetch from it.
async fn ensure_public_url(url: &url::Url) -> SourceResult<()> {
    let addresses: Vec<IpAddr> = match url.host() {
        Some(url::Host::Ipv4(ip)) => vec![IpAddr::V4(ip)],
        Some(url::Host::Ipv6(ip)) => vec![IpAddr::V6(ip)],
        Some(url::Host::Domain(name)) => {
            let port = url.port_or_known_default().unwrap_or(80);
            let resolved = tokio::net::lookup_host((name.to_owned(), port))
                .await
                .map_err(|e| {
                    SourceError::Network(format!("could not resolve script host {name}: {e}"))
                })?;
            resolved.map(|socket| socket.ip()).collect()
        }
        None => return Err(SourceError::InvalidConfig("Script URL has no host".into())),
    };
    if addresses.is_empty() {
        return Err(SourceError::Network(format!(
            "could not resolve script host {}",
            url.host_str().unwrap_or("")
        )));
    }
    if let Some(address) = addresses.iter().find(|ip| is_local_address(**ip)) {
        return Err(SourceError::InvalidConfig(format!(
            "refusing to download a script from {address}: the host is on this machine or its local network"
        )));
    }
    Ok(())
}

/// Reads a downloaded script body. One that declares more than the limit is refused unread, and
/// one that merely sends more is cut off at the limit, so an oversized body is never buffered whole.
async fn read_script_body<S>(content_length: Option<u64>, stream: S) -> SourceResult<String>
where
    S: futures_util::Stream<Item = reqwest::Result<bytes::Bytes>>,
{
    if content_length.is_some_and(|length| length > MAX_SCRIPT_BYTES as u64) {
        return Err(SourceError::InvalidConfig(
            "Downloaded LX script exceeds 10 MiB limit".into(),
        ));
    }
    let mut body = Vec::new();
    let mut stream = std::pin::pin!(stream);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|e| SourceError::Network(format!("failed reading LX script body: {e}")))?;
        if body.len() + chunk.len() > MAX_SCRIPT_BYTES {
            return Err(SourceError::InvalidConfig(
                "Downloaded LX script exceeds 10 MiB limit".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| {
        SourceError::InvalidConfig("Downloaded file is not valid UTF-8 JavaScript".into())
    })
}

impl LxSourceManager {
    pub(crate) fn open(data_dir: Option<PathBuf>, cache_dir: Option<PathBuf>) -> Self {
        let storage_dir = data_dir.map(|d| d.join("musid").join("lx-sources"));
        let runtime_dir = cache_dir
            .unwrap_or_else(std::env::temp_dir)
            .join("musid")
            .join("lx-runtime");
        let manifest = storage_dir.as_deref().map_or_else(fresh_manifest, |dir| {
            load_manifest(&dir.join("manifest.json"))
        });
        // A script stored with a start-up failure stays out of rotation until the user acts on it.
        let suspended = manifest
            .scripts
            .iter()
            .filter(|script| script.last_error.is_some())
            .map(|script| script.id.clone())
            .collect();
        let http = reqwest::Client::builder()
            .timeout(DOWNLOAD_TIMEOUT)
            .user_agent("lx-music-desktop/2.8.0")
            .build()
            .unwrap_or_default();
        Self {
            storage_dir,
            runtime_dir,
            manifest: Mutex::new(manifest),
            suspended: Mutex::new(suspended),
            engines: Mutex::new(HashMap::new()),
            http,
        }
    }

    #[cfg(test)]
    fn in_dir(root: &Path) -> Self {
        Self::open(Some(root.join("data")), Some(root.join("cache")))
    }

    fn scripts_dir(&self) -> PathBuf {
        self.storage_dir
            .as_ref()
            .cloned()
            .unwrap_or_else(|| self.runtime_dir.join("ephemeral-scripts"))
            .join("scripts")
    }

    fn script_path(&self, id: &str) -> PathBuf {
        self.scripts_dir().join(format!("{id}.js"))
    }

    fn persist_manifest(&self, manifest: &StoredLxManifest) {
        let Some(ref dir) = self.storage_dir else {
            return;
        };
        if let Err(error) = std::fs::create_dir_all(dir) {
            tracing::warn!(
                path = %dir.display(),
                %error,
                "could not create the LX source directory"
            );
            return;
        }
        let Ok(bytes) = serde_json::to_vec_pretty(manifest) else {
            return;
        };
        let target = dir.join("manifest.json");
        if let Err(reason) = persist_via_tempfile(&target, &bytes) {
            // The temporary file could not be moved into place; a plain write beats losing the manifest.
            match std::fs::write(&target, &bytes) {
                Ok(()) => tracing::warn!(
                    path = %target.display(),
                    %reason,
                    "could not replace the LX source manifest atomically; wrote it directly"
                ),
                Err(error) => tracing::warn!(
                    path = %target.display(),
                    %error,
                    %reason,
                    "could not save the LX source manifest"
                ),
            }
        }
    }

    pub(crate) fn state(&self) -> MusidLxState {
        // Read before the manifest is locked: it walks the VoiceFox folder.
        let voicefox_importable = voicefox_importable();
        let guard = self.manifest.lock();
        MusidLxState {
            prefer_lx: guard.prefer_lx,
            node_available: node_capabilities().available,
            voicefox_importable,
            scripts: guard.scripts.iter().map(StoredLxScript::to_info).collect(),
        }
    }

    pub(crate) fn prefer_lx(&self) -> bool {
        self.manifest.lock().prefer_lx
    }

    pub(crate) fn has_enabled_scripts_for(&self, provider_id: &str) -> bool {
        let Some(platform) = lx_platform_of(provider_id) else {
            return false;
        };
        !self.active_script_ids(platform).is_empty()
    }

    /// Enabled scripts that are not suspended and declare `platform`, in the user's order.
    fn active_script_ids(&self, platform: &str) -> Vec<String> {
        let guard = self.manifest.lock();
        let suspended = self.suspended.lock();
        guard
            .scripts
            .iter()
            .filter(|s| {
                s.enabled
                    && !suspended.contains(&s.id)
                    && (s.platforms.is_empty() || s.platforms.iter().any(|p| p == platform))
            })
            .map(|s| s.id.clone())
            .collect()
    }

    pub(crate) fn set_prefer_lx(&self, prefer_lx: bool) -> MusidLxState {
        {
            let mut guard = self.manifest.lock();
            guard.prefer_lx = prefer_lx;
            self.persist_manifest(&guard);
        }
        self.state()
    }

    pub(crate) fn set_enabled(&self, script_id: &str, enabled: bool) -> SourceResult<MusidLxState> {
        {
            let mut guard = self.manifest.lock();
            let entry = guard
                .scripts
                .iter_mut()
                .find(|s| s.id == script_id)
                .ok_or_else(|| SourceError::InvalidConfig("LX source script not found".into()))?;
            entry.enabled = enabled;
            self.persist_manifest(&guard);
        }
        if enabled {
            // Enabling it again is the user asking for a fresh start.
            self.suspended.lock().remove(script_id);
        } else {
            self.engines.lock().remove(script_id);
        }
        Ok(self.state())
    }

    pub(crate) fn move_script(&self, script_id: &str, delta: i32) -> SourceResult<MusidLxState> {
        {
            let mut guard = self.manifest.lock();
            let index = guard
                .scripts
                .iter()
                .position(|s| s.id == script_id)
                .ok_or_else(|| SourceError::InvalidConfig("LX source script not found".into()))?;
            // `unsigned_abs`: `-delta` would overflow for the most negative delta.
            let distance = delta.unsigned_abs() as usize;
            let target = if delta < 0 {
                index.saturating_sub(distance)
            } else {
                index
                    .saturating_add(distance)
                    .min(guard.scripts.len().saturating_sub(1))
            };
            if index != target {
                let item = guard.scripts.remove(index);
                guard.scripts.insert(target, item);
                self.persist_manifest(&guard);
            }
        }
        Ok(self.state())
    }

    pub(crate) fn remove_script(&self, script_id: &str) -> SourceResult<MusidLxState> {
        {
            let mut guard = self.manifest.lock();
            let before = guard.scripts.len();
            guard.scripts.retain(|s| s.id != script_id);
            if guard.scripts.len() == before {
                return Err(SourceError::InvalidConfig(
                    "LX source script not found".into(),
                ));
            }
            self.persist_manifest(&guard);
        }
        self.engines.lock().remove(script_id);
        self.suspended.lock().remove(script_id);
        let _ = std::fs::remove_file(self.script_path(script_id));
        Ok(self.state())
    }

    /// Imports or updates one script given its origin string (path or URL) and raw UTF-8 JS source.
    ///
    /// The new code is started once from a staged copy before it replaces anything. When the
    /// script works today and the new code does not start, the installed file, the engine and the
    /// stored entry stay as they are and the error is returned: a failed update never costs the
    /// user the script that worked.
    pub(crate) async fn install_script(
        self: &Arc<Self>,
        origin: String,
        code: String,
    ) -> SourceResult<MusidLxScriptInfo> {
        let trimmed_origin = origin.trim().to_owned();
        if trimmed_origin.is_empty() {
            return Err(SourceError::InvalidConfig(
                "Script origin cannot be empty".into(),
            ));
        }
        if code.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "LX source script is empty".into(),
            ));
        }
        if code.len() > MAX_SCRIPT_BYTES {
            return Err(SourceError::InvalidConfig(
                "LX source script exceeds 10 MiB limit".into(),
            ));
        }

        let id = script_id_for_origin(&trimmed_origin);
        let fallback_name = fallback_script_name(&trimmed_origin);
        let meta = parse_script_metadata(&code, &fallback_name);

        // Only a script that works today is worth protecting from an update that does not start.
        let (was_enabled, protect) = {
            let guard = self.manifest.lock();
            guard
                .scripts
                .iter()
                .find(|s| s.id == id)
                .map_or((true, false), |existing| {
                    (existing.enabled, existing.last_error.is_none())
                })
        };

        let scripts_dir = self.scripts_dir();
        let target_path = self.script_path(&id);
        let runtime_dir = self.runtime_dir.clone();
        let probed = tokio::task::spawn_blocking(move || {
            stage_and_probe(
                &scripts_dir,
                &target_path,
                code.into_bytes(),
                &runtime_dir,
                protect,
            )
        })
        .await
        .map_err(|e| SourceError::Other(e.to_string()))??;

        let (platforms, qualities, last_error) = match probed {
            Probe::Running(engine) => {
                let platforms = engine.capabilities.platform_list();
                let qualities = engine.capabilities.quality_union();
                let engine = Arc::new(Mutex::new(engine));
                let mut engines = self.engines.lock();
                // A disabled script is never asked, so it keeps no engine: the probe's is dropped.
                engines.remove(&id);
                if was_enabled {
                    engines.insert(id.clone(), engine);
                }
                (platforms, qualities, None)
            }
            Probe::Failed(error) => {
                self.engines.lock().remove(&id);
                (Vec::new(), Vec::new(), Some(error))
            }
        };
        // A script that did not start is left out of resolves until the user acts on it.
        if last_error.is_some() {
            self.suspended.lock().insert(id.clone());
        } else {
            self.suspended.lock().remove(&id);
        }

        let stored = StoredLxScript {
            id: id.clone(),
            name: meta.name,
            version: meta.version,
            author: meta.author,
            description: meta.description,
            origin: trimmed_origin,
            enabled: true,
            platforms,
            qualities,
            last_error,
        };
        let info = stored.to_info();
        {
            let mut guard = self.manifest.lock();
            if let Some(existing) = guard.scripts.iter_mut().find(|s| s.id == id) {
                *existing = stored;
                existing.enabled = was_enabled;
            } else {
                guard.scripts.push(stored);
            }
            self.persist_manifest(&guard);
        }
        Ok(info)
    }

    pub(crate) async fn import_file(
        self: &Arc<Self>,
        path: &Path,
    ) -> SourceResult<MusidLxScriptInfo> {
        let path_buf = path.to_path_buf();
        let code = tokio::task::spawn_blocking(move || -> SourceResult<String> {
            let meta = std::fs::metadata(&path_buf).map_err(|e| {
                SourceError::InvalidConfig(format!("cannot read {}: {e}", path_buf.display()))
            })?;
            if meta.len() > MAX_SCRIPT_BYTES as u64 {
                return Err(SourceError::InvalidConfig(
                    "LX source script exceeds 10 MiB limit".into(),
                ));
            }
            std::fs::read_to_string(&path_buf).map_err(|e| {
                SourceError::InvalidConfig(format!(
                    "cannot read UTF-8 JS script {}: {e}",
                    path_buf.display()
                ))
            })
        })
        .await
        .map_err(|e| SourceError::Other(e.to_string()))??;
        self.install_script(path.to_string_lossy().into_owned(), code)
            .await
    }

    /// Imports a script from an http(s) URL.
    ///
    /// A path on this machine is refused: the web reaches this through `musid_lx_import_url`, and
    /// a local file is imported through [`Self::import_file`] by the GTK file chooser. For a
    /// remote client the host must also be off this machine and its local network.
    pub(crate) async fn import_url_or_path(
        self: &Arc<Self>,
        input: &str,
        importer: Importer,
    ) -> SourceResult<MusidLxScriptInfo> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(SourceError::InvalidConfig("Enter a script URL".into()));
        }
        let url = script_url(trimmed)?;
        let public_only = importer == Importer::RemoteClient;
        // The host is checked before anything is requested from it.
        if public_only {
            ensure_public_url(&url).await?;
        }
        let response = self
            .http
            .get(url.clone())
            .send()
            .await
            .map_err(|e| SourceError::Network(format!("failed to download LX script: {e}")))?;
        // A redirect may lead to a host the first one was not: where the answer came from is
        // held to the same rule.
        if public_only && response.url() != &url {
            ensure_public_url(response.url()).await?;
        }
        if !response.status().is_success() {
            return Err(SourceError::Network(format!(
                "script download returned HTTP {}",
                response.status()
            )));
        }
        let code = read_script_body(response.content_length(), response.bytes_stream()).await?;
        self.install_script(trimmed.to_owned(), code).await
    }

    pub(crate) async fn reload_script(
        self: &Arc<Self>,
        script_id: &str,
    ) -> SourceResult<MusidLxScriptInfo> {
        let origin = {
            let guard = self.manifest.lock();
            guard
                .scripts
                .iter()
                .find(|s| s.id == script_id)
                .map(|s| s.origin.clone())
                .ok_or_else(|| SourceError::InvalidConfig("LX source script not found".into()))?
        };
        if origin.starts_with("http://") || origin.starts_with("https://") {
            if let Ok(updated) = self.import_url_or_path(&origin, Importer::User).await {
                return Ok(updated);
            }
        } else if let Some(local) = resolve_local_input_path(&origin)
            && let Ok(updated) = self.import_file(&local).await
        {
            return Ok(updated);
        }
        let cached_path = self.script_path(script_id);
        let code = std::fs::read_to_string(&cached_path).map_err(|e| {
            SourceError::InvalidConfig(format!("cached LX script missing ({}): {e}", origin))
        })?;
        self.install_script(origin, code).await
    }

    pub(crate) async fn import_from_voicefox(
        self: &Arc<Self>,
    ) -> SourceResult<Vec<MusidLxScriptInfo>> {
        let discovered = discover_voicefox_scripts();
        if discovered.is_empty() {
            return Err(SourceError::InvalidConfig(
                "No VoiceFox LX custom source scripts found in ~/.config/voicefox".into(),
            ));
        }
        let mut imported = Vec::with_capacity(discovered.len());
        for (origin, code) in discovered {
            if let Ok(info) = self.install_script(origin, code).await {
                imported.push(info);
            }
        }
        if imported.is_empty() {
            return Err(SourceError::InvalidConfig(
                "Could not initialize any VoiceFox LX source scripts".into(),
            ));
        }
        Ok(imported)
    }

    fn ensure_engine(&self, script_id: &str) -> Result<Arc<Mutex<LxNodeEngine>>, String> {
        let existing = self.engines.lock().get(script_id).cloned();
        if let Some(engine) = &existing
            && let Some(reason) = engine.lock().overflow.lock().clone()
        {
            // Killed for flooding its output: the script fails instead of the engine restarting.
            self.engines.lock().remove(script_id);
            return Err(format!("JS engine killed ({reason})"));
        }
        if let Some(existing) = existing {
            return Ok(existing);
        }
        let path = self.script_path(script_id);
        if !path.is_file() {
            return Err("cached LX script file does not exist".to_owned());
        }
        let engine = Arc::new(Mutex::new(LxNodeEngine::spawn(&path, &self.runtime_dir)?));
        Ok(Arc::clone(
            self.engines
                .lock()
                .entry(script_id.to_owned())
                .or_insert(engine),
        ))
    }

    fn record_runtime_status(
        &self,
        script_id: &str,
        platforms_qualities: Option<(Vec<String>, Vec<String>)>,
        error: Option<String>,
    ) {
        let mut guard = self.manifest.lock();
        if let Some(entry) = guard.scripts.iter_mut().find(|s| s.id == script_id) {
            let mut changed = entry.last_error != error;
            entry.last_error = error;
            if let Some((platforms, qualities)) = platforms_qualities
                && !platforms.is_empty()
                && (entry.platforms != platforms || entry.qualities != qualities)
            {
                entry.platforms = platforms;
                entry.qualities = qualities;
                changed = true;
            }
            if changed {
                self.persist_manifest(&guard);
            }
        }
    }

    /// Takes a script out of rotation after its engine failed to start, died for good or was
    /// killed, and shows why on its stored entry.
    fn mark_failed(&self, script_id: &str, error: &str) {
        self.suspended.lock().insert(script_id.to_owned());
        self.record_runtime_status(script_id, None, Some(error.to_owned()));
    }

    /// Attempts to resolve a playable HTTP(S) `StreamInfo` for `track` across enabled LX scripts
    /// in user-configured priority order.
    pub(crate) async fn resolve_stream(
        self: &Arc<Self>,
        track: &Track,
        requested: StreamQuality,
    ) -> Option<StreamInfo> {
        let platform = lx_platform_of(&track.id.provider)?;
        let active_ids = self.active_script_ids(platform);
        if active_ids.is_empty() {
            return None;
        }

        let manager = Arc::clone(self);
        let track_clone = track.clone();
        tokio::task::spawn_blocking(move || {
            manager.resolve_stream_blocking(&active_ids, platform, &track_clone, requested)
        })
        .await
        .ok()
        .flatten()
    }

    fn resolve_stream_blocking(
        &self,
        script_ids: &[String],
        platform: &str,
        track: &Track,
        requested: StreamQuality,
    ) -> Option<StreamInfo> {
        // Why each script that was asked did not answer, for one line once none of them did.
        let mut failures: Vec<(&str, String)> = Vec::new();
        for script_id in script_ids {
            let engine = match self.ensure_engine(script_id) {
                Ok(engine) => engine,
                Err(err) => {
                    self.mark_failed(script_id, &err);
                    failures.push((script_id.as_str(), err));
                    continue;
                }
            };

            let (supports, declared_qualities, platforms, union_qualities) = {
                let guard = engine.lock();
                (
                    guard.capabilities.supports_action(platform, "musicUrl"),
                    guard.capabilities.qualities_for(platform).to_vec(),
                    guard.capabilities.platform_list(),
                    guard.capabilities.quality_union(),
                )
            };
            self.record_runtime_status(script_id, Some((platforms, union_qualities)), None);
            if !supports {
                continue;
            }

            let Some((lx_tier, resolved_quality)) =
                select_lx_quality(requested, &declared_qualities)
            else {
                continue;
            };

            let music_info = build_lx_music_info(track, platform, lx_tier);
            let info = json!({
                "type": lx_tier,
                "musicInfo": music_info,
            });

            let outcome =
                self.call_engine_with_retry(script_id, &engine, "musicUrl", platform, &info);
            match outcome {
                Ok(value) => {
                    if let Some(url) = extract_http_stream_url(&value) {
                        let headers = extract_response_headers(&value);
                        return Some(StreamInfo {
                            url,
                            quality: resolved_quality,
                            format: infer_audio_format(lx_tier),
                            duration: track.duration,
                            expires_at_unix: None,
                            content_length: None,
                            checksum: None,
                            headers,
                            fallback_urls: Vec::new(),
                            index_range: None,
                            init_range: None,
                            max_chunk_size: None,
                            size_is_advisory: false,
                            checksum_algorithm: None,
                            fallback_endpoints: Vec::new(),
                        });
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        script_id = %script_id,
                        platform = %platform,
                        track = %track.title,
                        %error,
                        "LX custom source did not resolve track"
                    );
                    failures.push((script_id.as_str(), error));
                }
            }
        }
        self.log_all_failed("no LX custom source resolved the track", track, &failures);
        None
    }

    /// The name the preferences show a script under, or its id once it is no longer listed.
    fn script_name(&self, script_id: &str) -> String {
        self.manifest
            .lock()
            .scripts
            .iter()
            .find(|script| script.id == script_id)
            .map(|script| script.name.clone())
            .unwrap_or_else(|| script_id.to_owned())
    }

    /// One line naming every script that was asked and what each answered, for the log once
    /// none of them delivered.
    fn log_all_failed(&self, what: &str, track: &Track, failures: &[(&str, String)]) {
        if failures.is_empty() {
            return;
        }
        let reasons: Vec<String> = failures
            .iter()
            .map(|(script_id, reason)| format!("{}: {reason}", self.script_name(script_id)))
            .collect();
        tracing::warn!(
            track = %track.title,
            "{} ({})",
            what,
            reasons.join("; ")
        );
    }

    /// Attempts to fetch LRC lyrics (+ translation / romanization) via enabled LX scripts that
    /// declare the `lyric` action for the track's platform.
    pub(crate) async fn resolve_lyrics(self: &Arc<Self>, track: &Track) -> Option<LyricDocument> {
        let platform = lx_platform_of(&track.id.provider)?;
        let active_ids = self.active_script_ids(platform);
        if active_ids.is_empty() {
            return None;
        }
        let manager = Arc::clone(self);
        let track_clone = track.clone();
        tokio::task::spawn_blocking(move || {
            let mut failures: Vec<(&str, String)> = Vec::new();
            for script_id in &active_ids {
                let engine = match manager.ensure_engine(script_id) {
                    Ok(engine) => engine,
                    Err(err) => {
                        manager.mark_failed(script_id, &err);
                        failures.push((script_id.as_str(), err));
                        continue;
                    }
                };
                let supports = {
                    let guard = engine.lock();
                    guard.capabilities.supports_action(platform, "lyric")
                };
                if !supports {
                    continue;
                }
                let info = json!({
                    "type": "lyric",
                    "musicInfo": build_lx_music_info(&track_clone, platform, "320k"),
                });
                match manager.call_engine_with_retry(script_id, &engine, "lyric", platform, &info) {
                    Ok(result) => match parse_lx_lyric_document(&result) {
                        Some(doc) => return Some(doc),
                        None => failures
                            .push((script_id.as_str(), "its answer held no lyrics".to_owned())),
                    },
                    Err(error) => failures.push((script_id.as_str(), error)),
                }
            }
            manager.log_all_failed(
                "no LX custom source resolved lyrics",
                &track_clone,
                &failures,
            );
            None
        })
        .await
        .ok()
        .flatten()
    }

    fn call_engine_with_retry(
        &self,
        script_id: &str,
        engine: &Arc<Mutex<LxNodeEngine>>,
        action: &str,
        platform: &str,
        info: &Value,
    ) -> Result<Value, String> {
        let first = {
            let guard = engine.lock();
            guard.call_action(action, platform, info)
        };
        let err = match first {
            Ok(value) => return Ok(value),
            Err(err) => err,
        };
        // An engine killed for flooding its output would only flood again: fail the script.
        let overflow = engine.lock().overflow.lock().clone();
        if let Some(why) = overflow {
            let err = format!("JS engine killed ({why})");
            self.mark_failed(script_id, &err);
            return Err(err);
        }
        if !is_engine_transport_failure(&err) {
            return Err(err);
        }
        let script_path = self.script_path(script_id);
        let restarted = match LxNodeEngine::spawn(&script_path, &self.runtime_dir) {
            Ok(restarted) => restarted,
            Err(err) => {
                // The engine is gone and will not come back: take the script out of rotation.
                self.mark_failed(script_id, &err);
                return Err(err);
            }
        };
        let mut guard = engine.lock();
        *guard = restarted;
        guard.call_action(action, platform, info)
    }
}

fn resolve_local_input_path(input: &str) -> Option<PathBuf> {
    let raw = input.strip_prefix("file://").unwrap_or(input);
    let candidate = if let Some(rel) = raw.strip_prefix("~/") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rel))?
    } else {
        PathBuf::from(raw)
    };
    candidate.is_file().then_some(candidate)
}

/// A script file's text when it is one worth reading: no larger than `MAX_SCRIPT_BYTES`, so an
/// oversized file is left unread, and not blank.
fn read_script_file(path: &Path) -> Option<String> {
    let length = std::fs::metadata(path).ok()?.len();
    if length > MAX_SCRIPT_BYTES as u64 {
        return None;
    }
    let code = std::fs::read_to_string(path).ok()?;
    (!code.trim().is_empty()).then_some(code)
}

/// Whether a script is a test fixture, which a source tool's own test run leaves behind: its
/// name says so.
fn is_test_fixture(code: &str) -> bool {
    parse_script_metadata(code, "")
        .name
        .to_lowercase()
        .contains("test source")
}

/// How many scripts a VoiceFox installation lists, remembered for a few seconds: the preferences
/// show the count and are redrawn often, while counting walks the folder.
fn voicefox_importable() -> u32 {
    static CACHED: Mutex<Option<(Instant, u32)>> = Mutex::new(None);
    let mut cached = CACHED.lock();
    if let Some((at, count)) = *cached
        && at.elapsed() < Duration::from_secs(5)
    {
        return count;
    }
    let count = discover_voicefox_scripts().len() as u32;
    *cached = Some((Instant::now(), count));
    count
}

/// Lists `code` under `origin` once per content: a file cached under several names is one script.
fn push_script_once(
    out: &mut Vec<(String, String)>,
    seen_origins: &mut HashSet<String>,
    seen_contents: &mut HashSet<String>,
    origin: String,
    code: String,
) {
    if !seen_contents.insert(md5_hex(code.as_bytes())) {
        return;
    }
    seen_origins.insert(script_id_for_origin(&origin));
    out.push((origin, code));
}

/// Discovers existing LX scripts configured in `~/.config/voicefox/config.toml` and cached under
/// `~/.config/voicefox/sources/` so VoiceFox users can import their working scripts in one click.
/// A file is read only when its size says it is a script; the folder itself is walked only when
/// the configuration lists nothing that could be read.
fn discover_voicefox_scripts() -> Vec<(String, String)> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let vf_dir = home.join(".config").join("voicefox");
    let sources_dir = vf_dir.join("sources");
    let mut out = Vec::new();
    let mut seen_origins = HashSet::new();
    let mut seen_contents = HashSet::new();

    if let Ok(config_text) = std::fs::read_to_string(vf_dir.join("config.toml")) {
        for origin in extract_voicefox_js_sources(&config_text) {
            // One of the configuration's entries, where VoiceFox cached it, or the file it names.
            let path = resolve_local_input_path(&origin).unwrap_or_else(|| {
                sources_dir.join(format!("{}.js", script_id_for_origin(&origin)))
            });
            if let Some(code) = read_script_file(&path) {
                push_script_once(
                    &mut out,
                    &mut seen_origins,
                    &mut seen_contents,
                    origin,
                    code,
                );
            }
        }
    }

    if out.is_empty()
        && let Ok(entries) = std::fs::read_dir(&sources_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("js") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_owned();
            if seen_origins.contains(&stem) {
                continue;
            }
            let Some(code) = read_script_file(&path) else {
                continue;
            };
            if !code.contains("EVENT_NAMES") || is_test_fixture(&code) {
                continue;
            }
            push_script_once(
                &mut out,
                &mut seen_origins,
                &mut seen_contents,
                path.to_string_lossy().into_owned(),
                code,
            );
        }
    }
    out
}

/// The line without the `#` comment that ends it; a `#` inside quotes is part of a value, as
/// the fragment of a URL is.
fn without_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    for (index, character) in line.char_indices() {
        match quote {
            Some(open) if character == open => quote = None,
            Some(_) => {}
            None if character == '"' || character == '\'' => quote = Some(character),
            None if character == '#' => return line.get(..index).unwrap_or(line),
            None => {}
        }
    }
    line
}

fn extract_voicefox_js_sources(toml_text: &str) -> Vec<String> {
    let mut in_array = false;
    let mut items = Vec::new();
    for line in toml_text.lines() {
        let code = without_comment(line).trim();
        if !in_array {
            if let Some(rest) = code.strip_prefix("js_sources") {
                let rest = rest.trim_start();
                if let Some(after_eq) = rest.strip_prefix('=') {
                    in_array = true;
                    collect_quoted_strings(after_eq, &mut items);
                    if after_eq.contains(']') {
                        break;
                    }
                }
            }
        } else {
            collect_quoted_strings(code, &mut items);
            if code.contains(']') {
                break;
            }
        }
    }
    items
}

fn collect_quoted_strings(segment: &str, out: &mut Vec<String>) {
    let mut parts = segment.split('"');
    let _ = parts.next();
    while let Some(quoted) = parts.next() {
        if parts.next().is_none() {
            break;
        }
        let val = quoted.trim();
        if !val.is_empty() {
            out.push(val.to_owned());
        }
    }
}

/// The tiers a request may be asked of a script, best first, and the quality each one answers.
/// `24bit` and `192k` are the names some scripts give the 24-bit FLAC and 320k-class tiers.
fn select_lx_quality(
    requested: StreamQuality,
    declared: &[String],
) -> Option<(&'static str, StreamQuality)> {
    let candidates: &[(&str, StreamQuality)] = match requested {
        StreamQuality::HiRes => &[
            ("hires", StreamQuality::HiRes),
            ("flac24bit", StreamQuality::HiRes),
            ("24bit", StreamQuality::HiRes),
            ("flac", StreamQuality::Lossless),
            ("320k", StreamQuality::High),
            ("192k", StreamQuality::High),
            ("128k", StreamQuality::Low),
        ],
        StreamQuality::Lossless => &[
            ("flac", StreamQuality::Lossless),
            ("320k", StreamQuality::High),
            ("192k", StreamQuality::High),
            ("128k", StreamQuality::Low),
        ],
        StreamQuality::High => &[
            ("320k", StreamQuality::High),
            ("192k", StreamQuality::High),
            ("128k", StreamQuality::Low),
        ],
        StreamQuality::Standard | StreamQuality::Low | StreamQuality::Unknown => {
            &[("128k", StreamQuality::Low)]
        }
    };
    if declared.is_empty() {
        // Nothing is declared to match against: ask for the long-standing name of the best tier.
        return candidates
            .iter()
            .find(|(tier, _)| *tier != "hires")
            .copied();
    }
    candidates
        .iter()
        .find(|(tier, _)| declared.iter().any(|d| d.eq_ignore_ascii_case(tier)))
        .copied()
}

fn infer_audio_format(lx_tier: &str) -> AudioFormat {
    match lx_tier {
        "flac" | "flac24bit" | "hires" | "24bit" => AudioFormat::Flac,
        "320k" | "192k" | "128k" => AudioFormat::Mp3,
        _ => AudioFormat::Unknown,
    }
}

/// Builds a full LX Music Desktop-compatible `musicInfo` payload from a `musid_dli::Track`.
pub(crate) fn build_lx_music_info(track: &Track, platform: &str, requested_tier: &str) -> Value {
    let mut info = serde_json::Map::new();
    for (key, value) in &track.extra {
        info.insert(key.clone(), Value::String(value.clone()));
    }

    let raw_id = track.id.id.trim();
    let songmid = match platform {
        "kw" => track
            .extra
            .get("rid")
            .map(String::as_str)
            .unwrap_or(raw_id)
            .strip_prefix("MUSIC_")
            .unwrap_or(raw_id)
            .to_owned(),
        "mg" => track
            .extra
            .get("copyrightId")
            .cloned()
            .unwrap_or_else(|| raw_id.to_owned()),
        _ => raw_id.to_owned(),
    };

    info.insert("songmid".into(), Value::String(songmid.clone()));
    info.entry("id")
        .or_insert_with(|| Value::String(songmid.clone()));
    info.entry("songId")
        .or_insert_with(|| Value::String(raw_id.to_owned()));

    if platform == "tx" {
        let media_mid = track
            .extra
            .get("strMediaMid")
            .cloned()
            .unwrap_or_else(|| songmid.clone());
        info.insert("strMediaMid".into(), Value::String(media_mid.clone()));
        info.insert("mediaId".into(), Value::String(media_mid));
    } else if platform == "mg" {
        info.insert("copyrightId".into(), Value::String(songmid));
        if let Some(content_id) = track.extra.get("contentId") {
            info.insert("contentId".into(), Value::String(content_id.clone()));
        }
    }

    let kugou_tier_hash = |tier: &str| -> Option<&str> {
        let key = match tier {
            "flac24bit" | "hires" | "24bit" => "ResFileHash",
            "flac" => "SQFileHash",
            "320k" => "HQFileHash",
            _ => "FileHash",
        };
        track
            .extra
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    };
    let primary_hash = kugou_tier_hash(requested_tier)
        .or_else(|| track.extra.get("hash").map(String::as_str))
        .or_else(|| kugou_tier_hash("flac"))
        .or_else(|| kugou_tier_hash("320k"))
        .or_else(|| kugou_tier_hash("128k"));
    if let Some(hash) = primary_hash {
        info.insert("hash".into(), Value::String(hash.to_owned()));
    }

    info.insert("name".into(), Value::String(track.title.clone()));
    info.insert("singer".into(), Value::String(track.artists.join("、")));
    let album_name = track.album.clone().unwrap_or_default();
    let album_id = track
        .album_id
        .clone()
        .or_else(|| track.extra.get("album_id").cloned())
        .unwrap_or_default();
    info.insert("albumName".into(), Value::String(album_name));
    info.insert("albumId".into(), Value::String(album_id));

    let secs = track.duration.map_or(0, |d| d.as_secs());
    info.insert(
        "interval".into(),
        Value::String(format!("{:02}:{:02}", secs / 60, secs % 60)),
    );
    info.insert("_interval".into(), Value::Number(secs.into()));
    info.insert("source".into(), Value::String(platform.to_owned()));

    // Every tier a request may name is listed, or a script reading `_types[info.type]` finds nothing.
    let mut types = Vec::new();
    let mut types_map = serde_json::Map::new();
    for tier in ["128k", "320k", "flac", "flac24bit", "hires", "24bit"] {
        let mut entry = serde_json::Map::new();
        entry.insert("size".into(), Value::Null);
        if let Some(hash) = kugou_tier_hash(tier) {
            entry.insert("hash".into(), Value::String(hash.to_owned()));
        }
        let mut arr_item = entry.clone();
        arr_item.insert("type".into(), Value::String(tier.to_owned()));
        types.push(Value::Object(arr_item));
        types_map.insert(tier.to_owned(), Value::Object(entry));
    }
    info.insert("types".into(), Value::Array(types));
    info.insert("_types".into(), Value::Object(types_map));
    info.insert("typeUrl".into(), Value::Object(serde_json::Map::new()));
    info.entry("otherSource").or_insert(Value::Null);
    info.entry("lrc").or_insert(Value::Null);

    if let Some(ref cover) = track.artwork_url {
        info.entry("img")
            .or_insert_with(|| Value::String(cover.clone()));
        info.entry("picUrl")
            .or_insert_with(|| Value::String(cover.clone()));
    }

    Value::Object(info)
}

fn extract_http_stream_url(result: &Value) -> Option<String> {
    let url = result
        .as_str()
        .or_else(|| result.get("url").and_then(Value::as_str))
        .or_else(|| {
            result
                .get("data")
                .and_then(|d| d.get("url"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?;
    Some(url.to_owned())
}

fn extract_response_headers(result: &Value) -> Vec<(String, String)> {
    result
        .get("headers")
        .or_else(|| result.get("data").and_then(|d| d.get("headers")))
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_lx_lyric_document(result: &Value) -> Option<LyricDocument> {
    let data = result.get("data").unwrap_or(result);
    let original = data
        .get("lyric")
        .and_then(Value::as_str)
        .or_else(|| result.as_str())
        .unwrap_or_default();
    if original.trim().is_empty() {
        return None;
    }
    let translation = data
        .get("tlyric")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    let romanization = data
        .get("rlyric")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    Some(LyricDocument {
        format: LyricFormat::Lrc,
        lines: parse_lrc_lines(original),
        original: original.to_owned(),
        translation,
        romanization,
    })
}

fn parse_lrc_lines(raw: &str) -> Vec<LyricLine> {
    raw.lines()
        .filter_map(|line| {
            let end = line.find(']')?;
            let tag = line.get(1..end)?;
            let (m, s) = tag.split_once(':')?;
            let minutes: u64 = m.parse().ok()?;
            let seconds: f64 = s.parse().ok()?;
            Some(LyricLine {
                start_ms: minutes
                    .saturating_mul(60_000)
                    .saturating_add((seconds * 1000.0) as u64),
                end_ms: None,
                text: line.get(end + 1..)?.to_owned(),
                translations: BTreeMap::new(),
                romanization: None,
                words: Vec::new(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use musid_dli::TrackId;

    const WORKING_SCRIPT: &str = "/*!\n * @name Working Source\n * @version 1.0.0\n */\n";

    /// Puts a script straight into the manifest, as an earlier run left it, and returns its id.
    fn seed(
        manager: &LxSourceManager,
        origin: &str,
        name: &str,
        platforms: &[&str],
        last_error: Option<&str>,
    ) -> String {
        let id = script_id_for_origin(origin);
        manager.manifest.lock().scripts.push(StoredLxScript {
            id: id.clone(),
            name: name.into(),
            version: String::new(),
            author: String::new(),
            description: String::new(),
            origin: origin.into(),
            enabled: true,
            platforms: platforms.iter().map(|p| (*p).to_owned()).collect(),
            qualities: Vec::new(),
            last_error: last_error.map(str::to_owned),
        });
        if last_error.is_some() {
            manager.suspended.lock().insert(id.clone());
        }
        id
    }

    fn install_script_file(manager: &LxSourceManager, id: &str, code: &str) {
        std::fs::create_dir_all(manager.scripts_dir()).expect("scripts dir");
        std::fs::write(manager.script_path(id), code).expect("script file");
    }

    #[tokio::test]
    async fn a_script_whose_engine_failed_to_start_is_skipped_until_toggled() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manager = Arc::new(LxSourceManager::in_dir(temp.path()));
        // The cached file is gone, so starting the engine fails before Node is even asked.
        let id = seed(&manager, "/tmp/gone.js", "Gone", &["wy"], None);
        let track = test_track("netease", "186016", "晴天");

        assert!(
            manager
                .resolve_stream(&track, StreamQuality::High)
                .await
                .is_none()
        );
        assert_eq!(
            manager.state().scripts[0].last_error.as_deref(),
            Some("cached LX script file does not exist")
        );
        assert!(
            manager.active_script_ids("wy").is_empty(),
            "the failed script is skipped from now on"
        );
        assert!(!manager.has_enabled_scripts_for("netease"));
        assert!(manager.resolve_lyrics(&track).await.is_none());

        // A later session trusts the stored failure the same way instead of trying again.
        assert!(
            LxSourceManager::in_dir(temp.path())
                .active_script_ids("wy")
                .is_empty()
        );

        // Toggling the script is the user asking for another attempt.
        manager.set_enabled(&id, true).expect("toggle");
        assert_eq!(manager.active_script_ids("wy"), [id.as_str()]);
        assert!(
            manager
                .resolve_stream(&track, StreamQuality::High)
                .await
                .is_none()
        );
        assert!(
            manager.active_script_ids("wy").is_empty(),
            "a second failure is remembered the same way"
        );
    }

    #[test]
    fn engine_output_is_bounded() {
        let (tx, rx) = sync_channel(MAX_QUEUED_LINES);
        let waiting = AtomicBool::new(false);
        // Output nobody reads fills the queue only up to its bound.
        let flood = "garbage\n".repeat(MAX_QUEUED_LINES + 1);
        assert_eq!(
            pump_engine_output(flood.as_bytes(), &tx, &waiting),
            Err(OutputOverflow::QueueFull)
        );
        assert_eq!(rx.try_iter().count(), MAX_QUEUED_LINES);

        // A single line over the cap is refused without being queued.
        let (tx, rx) = sync_channel(MAX_QUEUED_LINES);
        let huge = format!("{}{}", "x".repeat(MAX_LINE_BYTES as usize + 1), '\n');
        assert_eq!(
            pump_engine_output(huge.as_bytes(), &tx, &waiting),
            Err(OutputOverflow::LineTooLong)
        );
        assert_eq!(rx.try_iter().count(), 0);

        // Events are only queued while a request waits to take them.
        let (tx, rx) = sync_channel(MAX_QUEUED_LINES);
        let events = "{\"type\":\"event\",\"event\":\"request\"}\n".repeat(MAX_QUEUED_LINES + 5);
        assert_eq!(pump_engine_output(events.as_bytes(), &tx, &waiting), Ok(()));
        assert_eq!(rx.try_iter().count(), 0);
        let (tx, rx) = sync_channel(MAX_QUEUED_LINES);
        waiting.store(true, Ordering::SeqCst);
        assert_eq!(
            pump_engine_output(events.as_bytes(), &tx, &waiting),
            Err(OutputOverflow::QueueFull)
        );
        assert_eq!(rx.try_iter().count(), MAX_QUEUED_LINES);
    }

    #[tokio::test]
    async fn a_download_stops_at_the_size_limit() {
        let chunk = bytes::Bytes::from(vec![b'x'; 1024 * 1024]);
        // A body that keeps sending past the limit is cut off there, not buffered whole.
        let endless = stream::iter((0..64).map(|_| Ok::<_, reqwest::Error>(chunk.clone())));
        let error = read_script_body(None, endless)
            .await
            .expect_err("over the limit");
        assert!(error.to_string().contains("10 MiB"), "{error}");

        // A body that declares more than the limit is refused unread.
        let error = read_script_body(Some(MAX_SCRIPT_BYTES as u64 + 1), stream::empty())
            .await
            .expect_err("declared over the limit");
        assert!(error.to_string().contains("10 MiB"), "{error}");

        // Up to the limit is read whole.
        let code = "const source = 1;";
        let fits = stream::iter([Ok::<_, reqwest::Error>(bytes::Bytes::from(code))]);
        assert_eq!(
            read_script_body(Some(code.len() as u64), fits)
                .await
                .expect("within the limit"),
            code
        );
    }

    #[test]
    fn prefer_lx_is_off_on_a_fresh_install_and_kept_once_stored() {
        let temp = tempfile::tempdir().expect("tempdir");
        assert!(
            !LxSourceManager::in_dir(temp.path()).prefer_lx(),
            "a fresh install does not put custom sources first"
        );
        LxSourceManager::in_dir(temp.path()).set_prefer_lx(true);
        assert!(
            LxSourceManager::in_dir(temp.path()).prefer_lx(),
            "a stored choice is kept"
        );

        let manifest = temp
            .path()
            .join("data")
            .join("musid")
            .join("lx-sources")
            .join("manifest.json");
        std::fs::write(&manifest, r#"{"version":1,"scripts":[]}"#).expect("manifest");
        assert!(
            !LxSourceManager::in_dir(temp.path()).prefer_lx(),
            "a manifest that says nothing on the matter reads as off"
        );
    }

    #[tokio::test]
    async fn an_update_that_does_not_start_keeps_the_working_script() {
        let temp = tempfile::tempdir().expect("tempdir");
        let manager = Arc::new(LxSourceManager::in_dir(temp.path()));
        let origin = "/tmp/working-source.js";
        let id = seed(&manager, origin, "Working Source", &["wy"], None);
        install_script_file(&manager, &id, WORKING_SCRIPT);
        // As an earlier import left it, with the version it read off the script's header.
        manager.manifest.lock().scripts[0].version = "1.0.0".into();
        let broken =
            "/*!\n * @name Working Source\n * @version 2.0.0\n */\nthrow new Error('boom');\n";

        let error = manager
            .install_script(origin.into(), broken.into())
            .await
            .expect_err("an update that does not start is refused");
        assert!(
            error.to_string().contains("previous version was kept"),
            "{error}"
        );

        // The installed file, the stored entry and the place in rotation are as they were.
        assert_eq!(
            std::fs::read_to_string(manager.script_path(&id)).expect("script file"),
            WORKING_SCRIPT
        );
        let state = manager.state();
        assert_eq!(state.scripts.len(), 1);
        assert_eq!(state.scripts[0].version, "1.0.0");
        assert_eq!(state.scripts[0].last_error, None);
        assert!(!manager.suspended.lock().contains(&id));

        // A script that never worked has nothing to lose: the new copy is stored with its error.
        let fresh_origin = "/tmp/never-worked.js";
        let fresh = manager
            .install_script(fresh_origin.into(), broken.into())
            .await
            .expect("a first import is stored even when it does not start");
        assert!(fresh.last_error.is_some());
        let again = "throw new Error('second');\n";
        manager
            .install_script(fresh_origin.into(), again.into())
            .await
            .expect("a script that never worked is replaced");
        assert_eq!(
            std::fs::read_to_string(manager.script_path(&fresh.id)).expect("script file"),
            again
        );
    }

    #[test]
    fn a_manifest_that_does_not_parse_is_kept_aside() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("data").join("musid").join("lx-sources");
        std::fs::create_dir_all(&dir).expect("manifest dir");
        let garbage = b"{\"version\": 1, \"prefer_lx\": true, \"scripts\": [{\"id\"";
        std::fs::write(dir.join("manifest.json"), garbage).expect("corrupt manifest");

        let manager = LxSourceManager::in_dir(temp.path());
        assert!(manager.state().scripts.is_empty());
        assert!(!manager.prefer_lx(), "the unparsable file is not trusted");
        assert_eq!(
            std::fs::read(dir.join("manifest.json.corrupt")).expect("kept beside"),
            garbage
        );

        // The next save writes a fresh manifest and leaves the kept copy alone.
        manager.set_prefer_lx(true);
        let saved = std::fs::read_to_string(dir.join("manifest.json")).expect("fresh manifest");
        assert!(saved.contains("\"prefer_lx\": true"), "{saved}");
        assert_eq!(
            std::fs::read(dir.join("manifest.json.corrupt")).expect("still kept"),
            garbage
        );
    }

    fn test_track(provider: &str, id: &str, title: &str) -> Track {
        Track {
            id: TrackId::new(provider, id),
            title: title.to_owned(),
            artists: Vec::new(),
            album: None,
            album_id: None,
            duration: None,
            artwork_url: None,
            isrc: None,
            available_qualities: Vec::new(),
            audio: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn parses_lx_header_comments_cleanly() {
        let script = r#"/*!
 * @name 六音自定义音源
 * @description 支持无损与高音质解析
 * @version v1.2.0
 * @author sixyin
 */
const { EVENT_NAMES, on, send } = globalThis.lx;
"#;
        let meta = parse_script_metadata(script, "fallback");
        assert_eq!(meta.name, "六音自定义音源");
        assert_eq!(meta.version, "v1.2.0");
        assert_eq!(meta.author, "sixyin");
        assert_eq!(meta.description, "支持无损与高音质解析");
    }

    #[test]
    fn a_hash_inside_quotes_is_part_of_the_url() {
        let toml = "js_sources = [\n  \"https://example.com/a.js#frag\", # cached\n  \"https://example.com/b.js\",\n]\n";
        assert_eq!(
            extract_voicefox_js_sources(toml),
            vec![
                "https://example.com/a.js#frag".to_owned(),
                "https://example.com/b.js".to_owned(),
            ]
        );
    }

    #[test]
    fn a_fixture_is_known_by_its_name() {
        assert!(is_test_fixture(
            "/*!\n * @name lx-tui test source\n * @version 1\n */\n"
        ));
        assert!(!is_test_fixture("/*!\n * @name 六音自定义音源\n */\n"));
    }

    #[test]
    fn the_same_script_under_two_names_is_listed_once() {
        let (mut out, mut origins, mut contents) = (Vec::new(), HashSet::new(), HashSet::new());
        push_script_once(
            &mut out,
            &mut origins,
            &mut contents,
            "a.js".into(),
            "const a = 1;".into(),
        );
        push_script_once(
            &mut out,
            &mut origins,
            &mut contents,
            "b.js".into(),
            "const a = 1;".into(),
        );
        push_script_once(
            &mut out,
            &mut origins,
            &mut contents,
            "c.js".into(),
            "const c = 1;".into(),
        );
        let listed: Vec<&str> = out.iter().map(|(origin, _)| origin.as_str()).collect();
        assert_eq!(listed, ["a.js", "c.js"]);
        assert!(origins.contains(&script_id_for_origin("a.js")));
    }

    #[test]
    fn a_file_is_read_only_when_its_size_says_it_is_a_script() {
        let temp = tempfile::tempdir().expect("tempdir");
        let big = temp.path().join("big.js");
        std::fs::write(&big, vec![b'x'; MAX_SCRIPT_BYTES + 1]).expect("file");
        assert!(read_script_file(&big).is_none());
        let blank = temp.path().join("blank.js");
        std::fs::write(&blank, " \n").expect("file");
        assert!(read_script_file(&blank).is_none());
        let small = temp.path().join("small.js");
        std::fs::write(&small, "const source = 1;").expect("file");
        assert_eq!(
            read_script_file(&small).as_deref(),
            Some("const source = 1;")
        );
    }

    #[test]
    fn an_engine_keeps_no_environment_key_twice() {
        let keys: Vec<String> = child_env_keys()
            .iter()
            .map(|key| key.to_lowercase())
            .collect();
        let distinct: HashSet<&String> = keys.iter().collect();
        assert_eq!(keys.len(), distinct.len(), "{keys:?}");
    }

    #[test]
    fn builds_platform_specific_music_info_fields() {
        let mut kg = test_track("kugou", "998877", "测试歌曲");
        kg.artists = vec!["歌手A".into(), "歌手B".into()];
        kg.duration = Some(Duration::from_secs(215));
        kg.extra.insert("FileHash".into(), "hash128".into());
        kg.extra.insert("SQFileHash".into(), "hashflac".into());
        let info = build_lx_music_info(&kg, "kg", "flac");
        assert_eq!(info["hash"], "hashflac");
        assert_eq!(info["_types"]["flac"]["hash"], "hashflac");
        assert_eq!(info["_types"]["128k"]["hash"], "hash128");
        assert_eq!(info["interval"], "03:35");

        let mut kw = test_track("kuwo", "MUSIC_228908", "晴天");
        kw.extra.insert("rid".into(), "MUSIC_228908".into());
        let kw_info = build_lx_music_info(&kw, "kw", "320k");
        assert_eq!(kw_info["songmid"], "228908");

        let mut mg = test_track("migu", "3790007", "稻香");
        mg.extra.insert("copyrightId".into(), "60054701923".into());
        let mg_info = build_lx_music_info(&mg, "mg", "320k");
        assert_eq!(mg_info["copyrightId"], "60054701923");
        assert_eq!(mg_info["songmid"], "60054701923");
    }

    #[tokio::test]
    async fn node_sandbox_runs_lx_script_end_to_end() {
        if !node_capabilities().available {
            return;
        }
        let temp = tempfile::tempdir().expect("tempdir");
        let manager = Arc::new(LxSourceManager::in_dir(temp.path()));

        let script = r#"/*!
 * @name Musid Test LX Source
 * @version 2.1.0
 * @author Musid
 */
const { EVENT_NAMES, on, send, utils } = globalThis.lx;
on(EVENT_NAMES.request, ({ source, action, info }) => {
    if (action === 'musicUrl') {
        const sig = utils.crypto.md5(`${source}:${info.musicInfo.songmid}:${info.type}`);
        return Promise.resolve(`https://cdn.example.test/audio/${source}/${info.musicInfo.songmid}.${info.type}?sig=${sig}`);
    }
    if (action === 'lyric') {
        return Promise.resolve({
            lyric: '[00:01.00]测试洛雪歌词\n',
            tlyric: '[00:01.00]LX Lyric Test\n',
        });
    }
    return Promise.reject(new Error('unsupported'));
});
send(EVENT_NAMES.inited, {
    status: true,
    sources: {
        wy: { name: 'wy', type: 'music', actions: ['musicUrl', 'lyric'], qualitys: ['128k', '320k', 'flac'] },
        kg: { name: 'kg', type: 'music', actions: ['musicUrl'], qualitys: ['128k', '320k'] },
    },
});
"#;
        let script_file = temp.path().join("test-lx.js");
        std::fs::write(&script_file, script).expect("write test script");

        let info = manager
            .import_file(&script_file)
            .await
            .expect("import script");
        assert_eq!(info.name, "Musid Test LX Source");
        assert_eq!(info.version, "2.1.0");
        assert_eq!(info.platforms, vec!["wy", "kg"]);
        assert_eq!(info.qualities, vec!["128k", "320k", "flac"]);
        assert!(info.last_error.is_none());

        let track = test_track("netease", "186016", "晴天");
        let stream = manager
            .resolve_stream(&track, StreamQuality::Lossless)
            .await
            .expect("resolve stream via LX");
        assert!(
            stream
                .url
                .starts_with("https://cdn.example.test/audio/wy/186016.flac?sig="),
            "unexpected stream url: {}",
            stream.url
        );
        assert_eq!(stream.quality, StreamQuality::Lossless);

        let lyric = manager
            .resolve_lyrics(&track)
            .await
            .expect("resolve lyric via LX");
        assert!(lyric.original.contains("测试洛雪歌词"));
        assert_eq!(
            lyric.translation.as_deref(),
            Some("[00:01.00]LX Lyric Test\n")
        );

        let state = manager.remove_script(&info.id).expect("remove script");
        assert!(state.scripts.is_empty());
    }
}
