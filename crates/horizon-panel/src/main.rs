//! Horizon control panel: an HTTPS dashboard for one server folder.
//!
//! Run `horizon-panel --dir <server folder>` and open the printed URL.
//! The first login is `admin` / `admin`; the panel forces a password change.
//! Server start/stop/restart and settings go through the existing
//! `horizon-server` CLI, so the panel and the CLI always agree on server.toml.

mod auth;
mod files;
mod http;
mod server;
mod tls;

use auth::Auth;
use http::{Request, Response};
use serde_json::{Value, json};
use std::{
    net::{SocketAddr, TcpListener, UdpSocket},
    path::PathBuf,
    sync::{Arc, Mutex},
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
    tls: tls::Identity,
    job: Mutex<Job>,
}

fn main() {
    let mut dir = PathBuf::from(".");
    let mut bind: SocketAddr = "0.0.0.0:8443".parse().expect("default bind");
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
                bind = match value.parse() {
                    Ok(address) => address,
                    Err(_) => {
                        eprintln!("--bind 格式应为 0.0.0.0:8443 或 127.0.0.1:8443");
                        std::process::exit(2);
                    }
                };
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
           --bind ADDR:PORT   监听地址（默认 0.0.0.0:8443，HTTPS 自签证书）\n\
           --reset-password   把管理员账户重置为 admin / admin，并要求下次登录修改\n\
           --help             显示此帮助\n\n\
         首次启动会生成自签证书和默认账户 admin / admin；首次登录必须修改密码。"
    );
}

fn run(dir: PathBuf, bind: SocketAddr, reset_password: bool) -> Result<(), String> {
    let dir = std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let auth = Auth::load_or_create(&dir)?;
    if reset_password {
        auth.reset_password()?;
        println!("管理员账户已重置为 admin / admin；下次登录必须修改密码。");
        return Ok(());
    }
    let identity = tls::load_or_generate(&dir, Some(bind.ip()))?;
    let listener = TcpListener::bind(bind).map_err(|e| format!("无法监听 {bind}: {e}"))?;
    let state = Arc::new(Panel {
        dir,
        bind,
        auth,
        tls: identity,
        job: Mutex::new(Job::default()),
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
    println!("  证书: {}", state.tls.cert_path.display());
    println!("  指纹: {}", state.tls.fingerprint);
    println!("  账户: admin / admin（首次登录必须修改密码）");
    println!("  HTTPS 使用自签证书；浏览器首次访问需要手动信任。");
    http::serve_tls(listener, state.tls.config.clone(), handler).map_err(|e| e.to_string())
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
        ("GET", "/api/cert.pem") => {
            return Response::text(200, "application/x-pem-file", tls::pem(&state.tls.cert_der))
                .with("Content-Disposition", "attachment; filename=\"horizon-panel-cert.pem\"");
        }
        ("GET", "/api/cert.der") => {
            return Response::bytes(200, "application/pkix-cert", state.tls.cert_der.clone())
                .with("Content-Disposition", "attachment; filename=\"horizon-panel-cert.der\"");
        }
        _ => {}
    }
    let token = request.cookie(COOKIE).unwrap_or_default();
    let Some(_username) = state.auth.session(&token) else {
        return Response::error(401, "请先登录");
    };
    let must_change = state.auth.must_change();
    match (method, path) {
        ("GET", "/api/me") => {
            return Response::json(
                200,
                &json!({
                    "username": state.auth.username(),
                    "must_change_password": must_change,
                    "version": VERSION,
                    "bind": state.bind.to_string(),
                    "server_dir": state.dir.display().to_string(),
                    "cert_fingerprint": state.tls.fingerprint,
                    "cert_path": state.tls.cert_path.display().to_string(),
                }),
            );
        }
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
        _ => Response::error(404, "没有这个接口"),
    }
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
        Err(error) => Response::error(401, &error),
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
