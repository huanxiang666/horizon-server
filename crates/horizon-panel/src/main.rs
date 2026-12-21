//! Horizon control panel: an HTTPS dashboard for one server folder.
//!
//! Run `horizon-panel --dir <server folder>` and open the printed URL.
//! The first login is `admin` / `admin`; the panel forces a password change.
//! Server start/stop/restart and settings go through the existing
//! `horizon-server` CLI, so the panel and the CLI always agree on server.toml.

mod auth;
mod files;
mod gateways;
mod http;
mod panel_config;
mod server;
mod terminal;
mod tls;

use auth::Auth;
use http::{Request, Response};
use rustls::ServerConfig;
use serde_json::{Value, json};
use std::{
    net::{SocketAddr, TcpListener, UdpSocket},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    thread,
};

const INDEX: &str = include_str!("../web/index.html");
const STYLE: &str = include_str!("../web/app.css");
const SCRIPT: &str = include_str!("../web/app.js");
const COOKIE: &str = "horizon_panel_session";
const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Job {
    running: bool,
    action: String,
    output: String,
    success: Option<bool>,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            running: false,
            action: String::new(),
            output: String::new(),
            success: None,
        }
    }
}

struct Panel {
    dir: PathBuf,
    bind: SocketAddr,
    auth: Auth,
    tls: Mutex<tls::Identity>,
    tls_config: Arc<RwLock<Arc<ServerConfig>>>,
    job: Mutex<Job>,
    terminals: terminal::Manager,
    gateways: gateways::Manager,
    configured_bind: Mutex<SocketAddr>,
}

fn main() {
    let mut dir = PathBuf::from(".");
    let mut bind: Option<SocketAddr> = None;
    let mut reset_password = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" => {
                let Some(value) = args.next() else {
                    eprintln!("--dir 需要一个目录");
                    std::process::exit(2);
                };
                dir = PathBuf::from(value);
            }
            "--bind" => {
                let Some(value) = args.next() else {
                    eprintln!("--bind 需要 ADDR:PORT");
                    std::process::exit(2);
                };
                bind = Some(match value.parse() {
                    Ok(address) => address,
                    Err(_) => {
                        eprintln!("--bind 格式应为 0.0.0.0:8005 或 127.0.0.1:8005");
                        std::process::exit(2);
                    }
                });
            }
            "--reset-password" => reset_password = true,
            "--help" | "-h" => {
                print_help();
                return;
            }
            "--version" | "-V" => {
                println!("horizon-panel {VERSION}");
                return;
            }
            other => {
                eprintln!("未知参数: {other}");
                print_help();
                std::process::exit(2);
            }
        }
    }
    if let Err(error) = run(dir, bind, reset_password) {
        eprintln!("horizon-panel: {error}");
        std::process::exit(1);
    }
}

fn print_help() {
    println!(
        "horizon-panel {VERSION} — Horizon 服务器 HTTPS 控制面板\n\n\
         用法: horizon-panel [--dir 服务器目录] [--bind 地址:端口] [--reset-password]\n\n\
           --dir DIR          服务器目录（默认当前目录）\n\
           --bind ADDR:PORT   监听地址；默认读取 .horizon-panel/bind，否则 0.0.0.0:8443\n\
           --reset-password   把管理员账户重置为 admin / admin，并要求下次登录修改\n\
           --help             显示此帮助\n\n\
         首次启动会生成自签证书和默认账户 admin / admin；首次登录必须修改密码。\n\
         登录后可在“服务器设置”修改监听端口（重启面板生效），在“HTTPS 证书”页切换证书。"
    );
}

fn run(dir: PathBuf, bind: Option<SocketAddr>, reset_password: bool) -> Result<(), String> {
    let dir = std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let auth = Auth::load_or_create(&dir)?;
    if reset_password {
        auth.reset_password()?;
        println!("管理员账户已重置为 admin / admin；下次登录必须修改密码。");
        return Ok(());
    }
    let bind = match bind {
        Some(bind) => bind,
        None => panel_config::load_bind(&dir)?
            .unwrap_or_else(|| "0.0.0.0:8443".parse().expect("default bind")),
    };
    let identity = tls::load_or_generate(&dir, Some(bind.ip()))?;
    let cert_path = identity.cert_path.clone();
    let fingerprint = identity.fingerprint.clone();
    let custom = identity.custom;
    let tls_config = Arc::new(RwLock::new(identity.config.clone()));
    let listener = TcpListener::bind(bind).map_err(|e| format!("无法监听 {bind}: {e}"))?;
    let state = Arc::new(Panel {
        dir,
        bind,
        auth,
        tls: Mutex::new(identity),
        tls_config,
        job: Mutex::new(Job::default()),
        terminals: terminal::Manager::new(),
        gateways: gateways::Manager::new(),
        configured_bind: Mutex::new(bind),
    });
    let handler: Arc<dyn Fn(&Request) -> Response + Send + Sync> = {
        let state = state.clone();
        Arc::new(move |request| route(&state, request))
    };
    println!("Horizon 控制面板已启动");
    println!("  地址: https://{}", display_address(&state));
    if state.bind.ip().is_unspecified() {
        if let Some(ip) = local_ip() {
            println!("  局域网: https://{ip}:{}", state.bind.port());
        }
    }
    println!("  证书: {}", cert_path.display());
    println!("  指纹: {}", fingerprint);
    println!("  类型: {}", if custom { "自定义证书" } else { "自签证书" });
    println!("  账户: admin / admin（首次登录必须修改密码）");
    println!("  HTTPS 使用自签证书；浏览器首次访问需要手动信任。");
    http::serve_tls(listener, state.tls_config.clone(), handler).map_err(|e| e.to_string())
}

fn display_address(state: &Panel) -> String {
    if state.bind.ip().is_unspecified() {
        format!("127.0.0.1:{}", state.bind.port())
    } else {
        state.bind.to_string()
    }
}

fn local_ip() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|address| address.ip())
}

fn route(state: &Arc<Panel>, request: &Request) -> Response {
    let method = request.method.as_str();
    let path = request.path.as_str();
    if method != "GET" && request.header("x-panel") != Some("1") {
        return Response::error(403, "缺少 X-Panel 请求头");
    }
    match (method, path) {
        ("GET", "/") => return Response::html(200, INDEX),
        ("GET", "/app.js") => return Response::text(200, "text/javascript; charset=utf-8", SCRIPT),
        ("GET", "/app.css") => return Response::text(200, "text/css; charset=utf-8", STYLE),
        ("GET", "/favicon.ico") => return Response::text(204, "image/x-icon", ""),
        ("POST", "/api/login") => return login(state, request),
        ("POST", "/api/logout") => return logout(state, request),
        ("GET", "/api/cert.pem") => return cert_pem_response(state),
        ("GET", "/api/cert.der") => return cert_der_response(state),
        _ => {}
    }
    let token = request.cookie(COOKIE).unwrap_or_default();
    let Some(_username) = state.auth.session(&token) else {
        return Response::error(401, "请先登录");
    };
    let must_change = state.auth.must_change();
    match (method, path) {
        ("GET", "/api/me") => return me_json(state, must_change),
        ("POST", "/api/change-password") => return change_password(state, request),
        _ => {}
    }
    if must_change {
        return Response::json(
            403,
            &json!({
                "error": "首次登录必须先修改管理员密码",
                "code": "must_change_password"
            }),
        );
    }
    match (method, path) {
        ("GET", "/api/status") => Response::json(200, &server::status(&state.dir)),
        ("GET", "/api/job") => Response::json(200, &job_json(state)),
        ("POST", "/api/panel/bind") => set_panel_bind(state, request),
        ("GET", "/api/gateways") => {
            Response::json(200, &json!({ "components": state.gateways.statuses(&state.dir) }))
        }
        ("GET", "/api/gateways/logs") => {
            let Some(id) = request.param("component") else {
                return Response::error(400, "缺少 component");
            };
            let lines = request
                .param("lines")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(200);
            match state.gateways.logs(&state.dir, &id, lines) {
                Ok(logs) => Response::json(200, &json!({ "logs": logs })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("POST", "/api/gateways/start") => gateway_control(state, request, "start"),
        ("POST", "/api/gateways/stop") => gateway_control(state, request, "stop"),
        ("POST", "/api/gateways/restart") => gateway_control(state, request, "restart"),
        ("POST", "/api/server/start") => start_job(state, "start"),
        ("POST", "/api/server/stop") => start_job(state, "stop"),
        ("POST", "/api/server/restart") => start_job(state, "restart"),
        ("GET", "/api/logs") => {
            let lines = request
                .param("lines")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(200);
            Response::json(200, &json!({ "logs": server::logs(&state.dir, lines) }))
        }
        ("GET", "/api/cert") => cert_json(state),
        ("POST", "/api/cert") => install_cert(state, request),
        ("POST", "/api/cert/reset") => reset_cert(state),
        ("GET", "/api/config") => match server::config(&state.dir) {
            Ok(config) => Response::json(200, &json!({ "config": config })),
            Err(error) => Response::error(400, &error),
        },
        ("PATCH", "/api/config") => patch_config(state, request),
        ("GET", "/api/files") => {
            let rel = request.param("path").unwrap_or_default();
            match files::list(&state.dir, &rel) {
                Ok((path, entries)) => Response::json(200, &json!({ "path": path, "entries": entries })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("GET", "/api/files/read") => {
            let rel = request.param("path").unwrap_or_default();
            match files::read(&state.dir, &rel) {
                Ok((path, content)) => Response::json(
                    200,
                    &json!({ "path": path, "content": content, "size": content.len() }),
                ),
                Err(error) => Response::error(400, &error),
            }
        }
        ("POST", "/api/files/write") => {
            let body = match json_body(request) {
                Ok(body) => body,
                Err(error) => return Response::error(400, &error),
            };
            let Some(rel) = body.get("path").and_then(Value::as_str) else {
                return Response::error(400, "缺少 path");
            };
            let Some(content) = body.get("content").and_then(Value::as_str) else {
                return Response::error(400, "缺少 content");
            };
            match files::write(&state.dir, rel, content) {
                Ok(path) => Response::json(200, &json!({ "ok": true, "path": path })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("POST", "/api/files/mkdir") => {
            let body = match json_body(request) {
                Ok(body) => body,
                Err(error) => return Response::error(400, &error),
            };
            let Some(rel) = body.get("path").and_then(Value::as_str) else {
                return Response::error(400, "缺少 path");
            };
            match files::create_dir(&state.dir, rel) {
                Ok(path) => Response::json(200, &json!({ "ok": true, "path": path })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("POST", "/api/files/rename") => {
            let body = match json_body(request) {
                Ok(body) => body,
                Err(error) => return Response::error(400, &error),
            };
            let Some(rel) = body.get("path").and_then(Value::as_str) else {
                return Response::error(400, "缺少 path");
            };
            let Some(name) = body.get("name").and_then(Value::as_str) else {
                return Response::error(400, "缺少 name");
            };
            match files::rename(&state.dir, rel, name) {
                Ok(path) => Response::json(200, &json!({ "ok": true, "path": path })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("POST", "/api/files/delete") => {
            let body = match json_body(request) {
                Ok(body) => body,
                Err(error) => return Response::error(400, &error),
            };
            let Some(rel) = body.get("path").and_then(Value::as_str) else {
                return Response::error(400, "缺少 path");
            };
            match files::delete(&state.dir, rel) {
                Ok(path) => Response::json(200, &json!({ "ok": true, "path": path })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("POST", "/api/files/upload") => {
            let dir = request.param("path").unwrap_or_default();
            let Some(name) = request.param("name") else {
                return Response::error(400, "缺少 name");
            };
            let overwrite = request.param("overwrite").as_deref() == Some("1");
            match files::upload(&state.dir, &dir, &name, &request.body, overwrite) {
                Ok(path) => Response::json(200, &json!({ "ok": true, "path": path })),
                Err(error) => Response::error(400, &error),
            }
        }
        ("GET", "/api/files/download") => {
            let rel = request.param("path").unwrap_or_default();
            match files::download_path(&state.dir, &rel) {
                Ok((target, shown)) => {
                    let name = Path::new(&shown)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("download")
                        .to_string();
                    Response::file(200, "application/octet-stream", target)
                        .with("Content-Disposition", download_disposition(&name))
                }
                Err(error) => Response::error(400, &error),
            }
        }
        ("GET", "/api/files/archive") => {
            let rel = request.param("path").unwrap_or_default();
            match files::archive(&state.dir, &rel) {
                Ok((temp, name)) => Response::temp_file(200, "application/zip", temp)
                    .with("Content-Disposition", download_disposition(&name)),
                Err(error) => Response::error(400, &error),
            }
        }
        ("GET", "/api/terminals") => Response::json(200, &json!({ "terminals": state.terminals.list() })),
        ("POST", "/api/terminals") => create_terminal(state, request),
        ("GET", "/api/terminal/output") => terminal_output(state, request),
        ("POST", "/api/terminal/input") => terminal_input(state, request),
        ("POST", "/api/terminal/stop") => terminal_control(state, request, "stop"),
        ("POST", "/api/terminal/restart") => terminal_control(state, request, "restart"),
        ("POST", "/api/terminal/close") => terminal_control(state, request, "close"),
        _ => Response::error(404, "没有这个接口"),
    }
}

fn me_json(state: &Arc<Panel>, must_change: bool) -> Response {
    let tls = state.tls.lock().unwrap_or_else(|p| p.into_inner());
    let configured_bind = state.configured_bind.lock().unwrap_or_else(|p| p.into_inner());
    Response::json(
        200,
        &json!({
            "username": state.auth.username(),
            "must_change_password": must_change,
            "version": VERSION,
            "bind": state.bind.to_string(),
            "configured_bind": configured_bind.to_string(),
            "server_dir": state.dir.display().to_string(),
            "cert_fingerprint": tls.fingerprint,
            "cert_path": tls.cert_path.display().to_string(),
            "cert_custom": tls.custom,
        }),
    )
}

fn cert_json(state: &Arc<Panel>) -> Response {
    let tls = state.tls.lock().unwrap_or_else(|p| p.into_inner());
    Response::json(
        200,
        &json!({
            "custom": tls.custom,
            "custom_certificate": tls.custom,
            "fingerprint": tls.fingerprint,
            "cert_path": tls.cert_path.display().to_string(),
            "self_signed": !tls.custom,
        }),
    )
}

fn cert_pem_response(state: &Arc<Panel>) -> Response {
    let tls = state.tls.lock().unwrap_or_else(|p| p.into_inner());
    Response::text(200, "application/x-pem-file", tls::pem_chain(&tls.chain_der))
        .with("Content-Disposition", "attachment; filename=\"horizon-panel-cert.pem\"")
}

fn cert_der_response(state: &Arc<Panel>) -> Response {
    let tls = state.tls.lock().unwrap_or_else(|p| p.into_inner());
    Response::bytes(200, "application/pkix-cert", tls.cert_der.clone())
        .with("Content-Disposition", "attachment; filename=\"horizon-panel-cert.der\"")
}

fn replace_tls(state: &Arc<Panel>, identity: tls::Identity) {
    *state.tls_config.write().unwrap_or_else(|p| p.into_inner()) = identity.config.clone();
    *state.tls.lock().unwrap_or_else(|p| p.into_inner()) = identity;
}

fn install_cert(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let Some(cert) = body.get("cert").and_then(Value::as_str) else {
        return Response::error(400, "缺少 cert PEM 内容");
    };
    let Some(key) = body.get("key").and_then(Value::as_str) else {
        return Response::error(400, "缺少 key PEM 内容");
    };
    match tls::install_pem(&state.dir, cert, key) {
        Ok(identity) => {
            replace_tls(state, identity);
            cert_json(state)
        }
        Err(error) => Response::error(400, &error),
    }
}

fn reset_cert(state: &Arc<Panel>) -> Response {
    match tls::reset_self_signed(&state.dir, Some(state.bind.ip())) {
        Ok(identity) => {
            replace_tls(state, identity);
            cert_json(state)
        }
        Err(error) => Response::error(400, &error),
    }
}

fn create_terminal(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let name = body.get("name").and_then(Value::as_str).unwrap_or("");
    let kind = body.get("kind").and_then(Value::as_str).unwrap_or("shell");
    let command = body.get("command").and_then(Value::as_str).unwrap_or("");
    match state.terminals.create(&state.dir, name, kind, command) {
        Ok(info) => Response::json(200, &json!({ "ok": true, "terminal": info })),
        Err(error) => Response::error(400, &error),
    }
}

fn terminal_output(state: &Arc<Panel>, request: &Request) -> Response {
    let Some(id) = request.param("id") else {
        return Response::error(400, "缺少 id");
    };
    let lines = request
        .param("lines")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(500);
    match state.terminals.output(&state.dir, &id, lines) {
        Ok((terminal, lines)) => Response::json(200, &json!({ "terminal": terminal, "lines": lines })),
        Err(error) => Response::error(404, &error),
    }
}

fn terminal_input(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let Some(id) = body.get("id").and_then(Value::as_str) else {
        return Response::error(400, "缺少 id");
    };
    let line = body.get("line").and_then(Value::as_str).unwrap_or("");
    match state.terminals.input(&state.dir, id, line) {
        Ok(output) => Response::json(200, &json!({ "ok": true, "output": output })),
        Err(error) => Response::error(400, &error),
    }
}

fn terminal_control(state: &Arc<Panel>, request: &Request, action: &str) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let Some(id) = body.get("id").and_then(Value::as_str) else {
        return Response::error(400, "缺少 id");
    };
    let result = match action {
        "stop" => state.terminals.stop(id).map(|terminal| json!({ "ok": true, "terminal": terminal })),
        "restart" => state.terminals.restart(id).map(|terminal| json!({ "ok": true, "terminal": terminal })),
        "close" => state.terminals.close(id).map(|()| json!({ "ok": true })),
        _ => Err("未知的终端操作".into()),
    };
    match result {
        Ok(value) => Response::json(200, &value),
        Err(error) => Response::error(400, &error),
    }
}

fn percent_encode_name(name: &str) -> String {
    let mut out = String::new();
    for byte in name.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn download_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let fallback = if fallback.is_empty() { "download".to_string() } else { fallback };
    format!(
        "attachment; filename=\"{fallback}\"; filename*=UTF-8''{}",
        percent_encode_name(name)
    )
}

fn login(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let username = body.get("username").and_then(Value::as_str).unwrap_or("");
    let password = body.get("password").and_then(Value::as_str).unwrap_or("");
    match state.auth.login(username, password) {
        Ok(token) => Response::json(
            200,
            &json!({
                "ok": true,
                "username": state.auth.username(),
                "must_change_password": state.auth.must_change(),
            }),
        )
        .with(
            "Set-Cookie",
            format!("{COOKIE}={token}; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=604800"),
        ),
        Err(error) => {
            let mut response = Response::error(
                if error.retry_after_seconds.is_some() { 429 } else { 401 },
                &error.message,
            );
            if let Some(seconds) = error.retry_after_seconds {
                response = response.with("Retry-After", seconds.to_string());
            }
            response
        }
    }
}

fn logout(state: &Arc<Panel>, request: &Request) -> Response {
    if let Some(token) = request.cookie(COOKIE) {
        state.auth.sign_out(&token);
    }
    Response::json(200, &json!({ "ok": true })).with(
        "Set-Cookie",
        format!("{COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Strict; Max-Age=0"),
    )
}

fn change_password(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let current = body.get("current").and_then(Value::as_str).unwrap_or("");
    let new = body.get("new").and_then(Value::as_str).unwrap_or("");
    match state.auth.change_password(current, new) {
        Ok(()) => Response::json(
            200,
            &json!({ "ok": true, "must_change_password": state.auth.must_change() }),
        ),
        Err(error) => Response::error(400, &error),
    }
}

fn set_panel_bind(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let Some(port) = body.get("port").and_then(Value::as_u64) else {
        return Response::error(400, "缺少端口；{\"port\": 8005}");
    };
    if !(1..=65535).contains(&port) {
        return Response::error(400, "监听端口必须在 1～65535 之间。");
    }
    let new_bind = SocketAddr::new(state.bind.ip(), port as u16);
    if let Err(error) = panel_config::save_bind(&state.dir, new_bind) {
        return Response::error(500, &error);
    }
    *state.configured_bind.lock().unwrap_or_else(|p| p.into_inner()) = new_bind;
    let restart_required = new_bind != state.bind;
    Response::json(
        200,
        &json!({
            "ok": true,
            "bind": new_bind.to_string(),
            "current": state.bind.to_string(),
            "restart_required": restart_required,
            "message": if restart_required {
                format!("端口已保存为 {port}；重启控制面板后生效。")
            } else {
                format!("当前已在 {port} 端口上运行。")
            }
        }),
    )
}

fn gateway_control(state: &Arc<Panel>, request: &Request, action: &str) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let Some(component) = body.get("component").and_then(Value::as_str) else {
        return Response::error(400, "缺少 component");
    };
    match state.gateways.control(&state.dir, component, action) {
        Ok(status) => Response::json(200, &json!({ "ok": true, "component": status })),
        Err(error) => Response::error(400, &error),
    }
}

fn patch_config(state: &Arc<Panel>, request: &Request) -> Response {
    let body = match json_body(request) {
        Ok(body) => body,
        Err(error) => return Response::error(400, &error),
    };
    let Some(changes) = body.get("changes").and_then(Value::as_object) else {
        return Response::error(400, "需要 {\"changes\": {...}}");
    };
    let mut pairs = Vec::new();
    for (key, value) in changes {
        if !allowed_setting(key) {
            return Response::error(403, &format!("{key} 不在面板设置页的可修改范围内"));
        }
        let text = match value {
            Value::String(value) => value.clone(),
            Value::Bool(value) => value.to_string(),
            Value::Number(value) => value.to_string(),
            _ => return Response::error(400, &format!("{key} 的值必须是字符串、数字或布尔值")),
        };
        pairs.push((key.clone(), text));
    }
    match server::set_config(&state.dir, &pairs) {
        Ok(output) => Response::json(200, &json!({ "ok": true, "output": output })),
        Err(error) => Response::error(400, &error),
    }
}

fn allowed_setting(key: &str) -> bool {
    matches!(
        key,
        "engine.restart_on_crash"
            | "engine.memory_limit_mb"
            | "engine.cpu_limit_percent"
            | "server.motd"
            | "server.max_players"
            | "world.difficulty"
            | "backups.every"
            | "backups.keep"
    )
}

fn start_job(state: &Arc<Panel>, action: &str) -> Response {
    {
        let mut job = state.job.lock().unwrap_or_else(|p| p.into_inner());
        if job.running {
            return Response::error(409, &format!("正在执行 {}，请等待完成", job.action));
        }
        job.running = true;
        job.action = action.to_string();
        job.output.clear();
        job.success = None;
    }
    let state = state.clone();
    let action_owned = action.to_string();
    thread::spawn(move || {
        let (success, output) = server::action(&state.dir, &action_owned);
        let mut job = state.job.lock().unwrap_or_else(|p| p.into_inner());
        job.running = false;
        job.output = output;
        job.success = Some(success);
    });
    Response::json(200, &json!({ "ok": true, "action": action }))
}

fn job_json(state: &Arc<Panel>) -> Value {
    let job = state.job.lock().unwrap_or_else(|p| p.into_inner());
    json!({
        "running": job.running,
        "action": job.action,
        "output": job.output,
        "success": job.success,
    })
}

fn json_body(request: &Request) -> Result<Value, String> {
    serde_json::from_slice(&request.body).map_err(|e| format!("请求 JSON 格式错误: {e}"))
}
