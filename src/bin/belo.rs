//! `belo`: CLI del MCP de belo pensado para agentes.
//! Mismo servidor y mismos tools que el MCP, pero: sin schemas ni instrucciones cargadas en el contexto,
//! comandos por intención, salida compacta (JSONL, sin nulls), `next:` con el comando siguiente
//! y `tx --wait` que espera la aprobación sin que el agente haga polling turno a turno.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64URL, Engine};
use belo_agent::belo::{find_https, now, WalletError};
use belo_agent::belo_real::{parse_body, pkce_challenge, tool_result};
use chacha20poly1305::aead::{rand_core::RngCore, OsRng};
use serde_json::{json, Value};
use std::{collections::HashMap, env, fs, path::PathBuf, process::exit, time::Duration};

const AUTH: &str = "https://bifrost.belo.app";
const RESOURCE: &str = "https://b2b.belo.app";
const PORT: u16 = 33418;
const READ: &str = "offline_access account:read transactions:read deposits:read transfers:read contacts:read vaults:read pix:read";
const OPERATE: &str = "transfers:initiate swaps:execute pix:write";
const BOOL_FLAGS: [&str; 5] = ["json", "all", "operate", "wait", "no-open"];

const HELP: &str = "belo — CLI del MCP de belo (https://b2b.belo.app/mcp)

Sesión:  login [--operate] · logout · profiles · use <perfil> · tools [nombre] · call <tool> [json]
Leer:    balances [--all] · txs [--currency C] [--type T] [--from F] [--to T] [--limit N]
         tx <id> [--wait] [--timeout SEG] · contacts [busqueda] · contact <id>
         networks <moneda> · deposit [moneda] · vaults
Cotizar: send <destino> <monto> <moneda> [--type BELOTAG|EMAIL|CVU|CBU|ALIAS|<red>]
         swap <PAR> <BUY|SELL> <monto> [--in MONEDA] · pix <clave> <monto_brl>
Mover:   confirm <transfer|swap|pix> <id>   (irreversible; solo tras un «sí» a ESA cotización)
Global:  --json (respuesta completa) · --profile NOMBRE (o BELO_PROFILE; default «default»)
Salidas: 0 ok · 1 error · 2 operación failed · 3 sigue pendiente al vencer --wait";

fn die(msg: &str, fix: &str) -> ! {
    eprintln!("error: {msg}");
    if !fix.is_empty() {
        eprintln!("fix: {fix}");
    }
    exit(1)
}

fn wallet_die(e: WalletError) -> ! {
    use WalletError::*;
    match e {
        NotConnected => die("sin sesión de belo o venció", "belo login"),
        NoPermission => die(
            "falta el permiso «Operar»",
            "belo login --operate (y tildá «Operar»)",
        ),
        RateLimited => die(
            "belo pidió esperar (demasiados pedidos)",
            "reintentá en 1 minuto",
        ),
        Blocked => die("belo/Cloudflare bloqueó el pedido", "contactar a belo"),
        NotFound => die("belo no encontró ese id en esta cuenta", ""),
        Rejected(m) => die(
            &format!("belo rechazó: {m}"),
            "no se movió plata; corregí y cotizá de nuevo",
        ),
        Ambiguous(m) => die(
            &format!("resultado incierto: {m}"),
            "si era un confirm, leé el estado real con `belo tx <id>`",
        ),
    }
}

// ---------- sesiones locales (~/.config/belo/profiles/<perfil>.json, 0600) ----------

/// Perfil activo: `--profile` > `BELO_PROFILE` > `belo use` (archivo `active`) > "default". Un perfil = una cuenta de belo logueada.
static PROFILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn valid_profile(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 40
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn profile() -> &'static str {
    PROFILE.get().map(String::as_str).unwrap_or("default")
}

fn profiles_dir() -> PathBuf {
    env::var("BELO_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(env::var("HOME").unwrap_or(".".into())).join(".config/belo")
        })
        .join("profiles")
}

fn path() -> PathBuf {
    profiles_dir().join(format!("{}.json", profile()))
}

fn load() -> Value {
    fs::read_to_string(path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!({}))
}

fn save(v: &Value) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let p = path();
    let _ = fs::create_dir_all(p.parent().unwrap());
    let f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&p);
    match f {
        Ok(f) => {
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            serde_json::to_writer(f, v).unwrap_or_else(|e| die(&e.to_string(), ""));
        }
        Err(e) => die(&format!("no se pudo guardar la sesión: {e}"), ""),
    }
}

fn rand_b64(n: usize) -> String {
    let mut b = vec![0u8; n];
    OsRng.fill_bytes(&mut b);
    B64URL.encode(b)
}

async fn token_req(form: &[(&str, &str)]) -> Result<Value, String> {
    let res = belo_agent::http()
        .post(format!("{AUTH}/oauth/token"))
        .form(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let v: Value = res.json().await.unwrap_or_default();
    if v["access_token"].is_string() {
        Ok(v)
    } else {
        Err(format!("{}", v["error"]))
    }
}

fn store_token(s: &mut Value, t: &Value) {
    s["access"] = t["access_token"].clone();
    if t["refresh_token"].is_string() {
        s["refresh"] = t["refresh_token"].clone();
    }
    s["exp"] = json!(now() + t["expires_in"].as_u64().unwrap_or(3600));
    s["sid"] = Value::Null;
}

async fn login(operate: bool, open_browser: bool) {
    let redirect = format!("http://localhost:{PORT}/callback");
    let mut s = load();
    if !s["client_id"].is_string() {
        // El registro dinámico vía b2b.belo.app lo bloquea Cloudflare; bifrost lo acepta.
        let v: Value = belo_agent::http()
            .post(format!("{AUTH}/oauth/register"))
            .json(
                &json!({"client_name": "belo-cli", "redirect_uris": [redirect],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"], "token_endpoint_auth_method": "none"}),
            )
            .send()
            .await
            .unwrap_or_else(|e| die(&e.to_string(), "revisá la red"))
            .json()
            .await
            .unwrap_or_default();
        s["client_id"] = v["client_id"]
            .as_str()
            .map(Into::into)
            .unwrap_or_else(|| die("belo rechazó el registro del cliente", "contactar a belo"));
    }
    let cid = s["client_id"].as_str().unwrap().to_string();
    let (verifier, state) = (rand_b64(32), rand_b64(16));
    let scope = if operate {
        format!("{READ} {OPERATE}")
    } else {
        READ.into()
    };
    let url = reqwest::Url::parse_with_params(
        &format!("{AUTH}/oauth/authorize"),
        &[
            ("response_type", "code"),
            ("client_id", &cid),
            ("redirect_uri", &redirect),
            ("code_challenge", &pkce_challenge(&verifier)),
            ("code_challenge_method", "S256"),
            ("state", &state),
            ("scope", &scope),
            ("resource", RESOURCE),
        ],
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", PORT))
        .await
        .unwrap_or_else(|e| {
            die(
                &format!("puerto {PORT} ocupado: {e}"),
                "cerrá el otro login",
            )
        });
    eprintln!("Abrí este link y entrá a belo (vence en 5 min):\n{url}");
    if open_browser {
        let _ = std::process::Command::new(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        })
        .arg(url.as_str())
        .status();
    }
    let code = tokio::time::timeout(Duration::from_secs(300), async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { continue };
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let target = req.split_whitespace().nth(1).unwrap_or("/");
            let Ok(u) = reqwest::Url::parse(&format!("http://x{target}")) else { continue };
            if u.path() != "/callback" {
                continue;
            }
            let q: HashMap<_, _> = u.query_pairs().into_owned().collect();
            let ok = q.get("state") == Some(&state) && q.contains_key("code");
            let body = if ok { "Listo: belo conectado. Volvé a la terminal." } else { "Login inválido o cancelado." };
            let _ = sock.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            if ok {
                break q["code"].clone();
            }
            if q.contains_key("error") {
                die(&format!("belo canceló el login: {}", q["error"]), "belo login");
            }
        }
    })
    .await
    .unwrap_or_else(|_| die("el login venció (5 min)", "belo login"));
    let t = token_req(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &redirect),
        ("client_id", &cid),
        ("code_verifier", &verifier),
        ("resource", RESOURCE),
    ])
    .await
    .unwrap_or_else(|e| die(&format!("belo no entregó el token: {e}"), "belo login"));
    store_token(&mut s, &t);
    s["scope"] = t["scope"].as_str().map(Into::into).unwrap_or(json!(scope));
    save(&s);
    println!(
        "ok: perfil «{}» conectado · permisos: {}",
        profile(),
        if operate {
            "consultar + operar"
        } else {
            "consultar"
        }
    );
}

async fn access_token(s: &mut Value) -> String {
    let Some(tok) = s["access"].as_str().map(String::from) else {
        wallet_die(WalletError::NotConnected)
    };
    if s["exp"].as_u64().unwrap_or(0) > now() + 60 {
        return tok;
    }
    let (Some(r), Some(c)) = (
        s["refresh"].as_str().map(String::from),
        s["client_id"].as_str().map(String::from),
    ) else {
        wallet_die(WalletError::NotConnected)
    };
    match token_req(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &r),
        ("client_id", &c),
        ("resource", RESOURCE),
    ])
    .await
    {
        Ok(t) => {
            store_token(s, &t);
            save(s);
            s["access"].as_str().unwrap().into()
        }
        Err(e) if e.contains("invalid_grant") => {
            // Otro proceso con el mismo perfil pudo renovar primero (el refresh token rota): usar el suyo.
            let fresh = load();
            match fresh["access"].as_str() {
                Some(t) if t != tok && fresh["exp"].as_u64().unwrap_or(0) > now() + 60 => {
                    *s = fresh.clone();
                    t.into()
                }
                _ => wallet_die(WalletError::NotConnected),
            }
        }
        Err(e) => wallet_die(WalletError::Ambiguous(format!("renovar sesión: {e}"))),
    }
}

// ---------- MCP (Streamable HTTP) ----------

async fn post(
    tok: &str,
    sid: Option<&str>,
    msg: &Value,
) -> Result<(u16, Option<String>, Value), WalletError> {
    let mut r = belo_agent::http()
        .post(env::var("BELO_MCP_URL").unwrap_or(format!("{RESOURCE}/mcp")))
        .bearer_auth(tok)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-06-18")
        .timeout(Duration::from_secs(30))
        .json(msg);
    if let Some(s) = sid.filter(|s| !s.is_empty()) {
        r = r.header("mcp-session-id", s);
    }
    let res = r
        .send()
        .await
        .map_err(|e| WalletError::Ambiguous(format!("red: {e}")))?;
    let code = res.status().as_u16();
    let hdr = |k: &str| {
        res.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .map(String::from)
    };
    let (sid, sse) = (
        hdr("mcp-session-id"),
        hdr("content-type").is_some_and(|c| c.starts_with("text/event-stream")),
    );
    let text = res
        .text()
        .await
        .map_err(|e| WalletError::Ambiguous(e.to_string()))?;
    match code {
        401 => Err(WalletError::NotConnected),
        403 if text.contains("<html") || text.to_lowercase().contains("cloudflare") => {
            Err(WalletError::Blocked)
        }
        403 => Err(WalletError::NoPermission),
        429 => Err(WalletError::RateLimited),
        500.. => Err(WalletError::Ambiguous(format!("belo respondió {code}"))),
        _ => Ok((code, sid, parse_body(&text, sse))),
    }
}

/// Un request JSON-RPC; la sesión MCP se reusa entre invocaciones (se guarda en el perfil).
async fn rpc(method: &str, params: Value) -> Result<Value, WalletError> {
    let mut s = load();
    let tok = access_token(&mut s).await;
    let msg = json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params});
    for retry in [true, false] {
        let sid = match s["sid"].as_str() {
            Some(sid) => sid.to_string(),
            None => {
                let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "belo-cli", "version": env!("CARGO_PKG_VERSION")}}});
                let (_, sid, _) = post(&tok, None, &init).await?;
                let sid = sid.unwrap_or_default();
                post(
                    &tok,
                    Some(&sid),
                    &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
                )
                .await?;
                s["sid"] = json!(sid);
                save(&s);
                sid
            }
        };
        let (code, _, v) = post(&tok, Some(&sid), &msg).await?;
        if retry && (code == 404 || code == 400) {
            s["sid"] = Value::Null; // sesión vencida: initialize de nuevo
            continue;
        }
        return Ok(v);
    }
    Err(WalletError::Ambiguous("belo no aceptó la sesión".into()))
}

async fn call(tool: &str, args: Value) -> Value {
    let v = rpc("tools/call", json!({"name": tool, "arguments": args}))
        .await
        .unwrap_or_else(|e| wallet_die(e));
    tool_result(&v).unwrap_or_else(|e| wallet_die(e))
}

// ---------- salida ----------

/// Saca nulls, strings vacíos y colecciones vacías: menos tokens, misma información.
fn compact(v: &Value) -> Option<Value> {
    match v {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::Array(a) => Some(Value::Array(a.iter().filter_map(compact).collect()))
            .filter(|x| x.as_array().is_some_and(|a| !a.is_empty())),
        Value::Object(m) => {
            let o: serde_json::Map<_, _> = m
                .iter()
                .filter_map(|(k, v)| compact(v).map(|v| (k.clone(), v)))
                .collect();
            (!o.is_empty()).then_some(Value::Object(o))
        }
        x => Some(x.clone()),
    }
}

fn data(v: &Value) -> &Value {
    if v["data"].is_null() {
        v
    } else {
        &v["data"]
    }
}

/// Listas: un objeto por línea (JSONL). Lo demás: JSON en una línea.
fn print(v: &Value) {
    let c = compact(v).unwrap_or(Value::Null);
    match &c {
        Value::Array(a) => a.iter().for_each(|x| println!("{x}")),
        x => println!("{x}"),
    }
}

fn status_of(v: &Value) -> String {
    data(v)["status"].as_str().unwrap_or("unknown").to_string()
}

// ---------- comandos ----------

/// Tipo de destino solo cuando no hay ambigüedad; ALIAS vs BELOTAG vs red cripto los elige el humano.
fn address_type(addr: &str) -> Option<&'static str> {
    let digits = addr.chars().all(|c| c.is_ascii_digit());
    if addr.contains('@') && addr.contains('.') && !addr.starts_with('@') {
        Some("EMAIL")
    } else if digits && addr.len() == 22 {
        Some(if addr.starts_with("000") {
            "CVU"
        } else {
            "CBU"
        })
    } else {
        None
    }
}

fn quote_out(v: &Value, kind: &str) {
    print(data(v));
    let id = data(v)["id"].as_str().unwrap_or("<id>");
    println!("human: mostrá destino, monto, comisión, tasa, vencimiento y debits; confirmá solo con un «sí» a esta cotización");
    println!("next: belo confirm {kind} {id}");
}

async fn wait_tx(id: &str, timeout: u64) -> ! {
    let start = now();
    loop {
        let v = call("belo_get_transaction", json!({"transactionId": id})).await;
        let st = status_of(&v);
        if st == "success" || st == "failed" || now() >= start + timeout {
            print(data(&v));
            exit(match st.as_str() {
                "success" => 0,
                "failed" => 2,
                _ => 3,
            });
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

struct Args {
    pos: Vec<String>,
    flags: HashMap<String, String>,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Self {
        let (mut pos, mut flags, mut it) = (vec![], HashMap::new(), raw.peekable());
        while let Some(a) = it.next() {
            match a.strip_prefix("--") {
                Some(k) if BOOL_FLAGS.contains(&k) => {
                    flags.insert(k.into(), "true".into());
                }
                Some(k) => {
                    flags.insert(
                        k.into(),
                        it.next()
                            .unwrap_or_else(|| die(&format!("--{k} necesita un valor"), "")),
                    );
                }
                None => pos.push(a),
            }
        }
        Args { pos, flags }
    }
    fn arg(&self, i: usize, name: &str) -> &str {
        self.pos
            .get(i)
            .map(String::as_str)
            .unwrap_or_else(|| die(&format!("falta <{name}>"), "belo help"))
    }
    fn has(&self, k: &str) -> bool {
        self.flags.contains_key(k)
    }
    /// Flags → argumentos del tool (`--currency X` → {"currency": "X"}).
    fn opts(&self, map: &[(&str, &str)]) -> Value {
        let mut o = serde_json::Map::new();
        for (flag, key) in map {
            if let Some(v) = self.flags.get(*flag) {
                o.insert(
                    (*key).into(),
                    v.parse::<u64>().map(Value::from).unwrap_or(json!(v)),
                );
            }
        }
        Value::Object(o)
    }
}

#[tokio::main]
async fn main() {
    let a = Args::parse(env::args().skip(1));
    let p = a
        .flags
        .get("profile")
        .cloned()
        .or_else(|| env::var("BELO_PROFILE").ok())
        .or_else(|| {
            fs::read_to_string(profiles_dir().join("active"))
                .ok()
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_else(|| "default".into());
    if !valid_profile(&p) {
        die(
            "nombre de perfil inválido",
            "usá letras, números, - o _ (máx. 40)",
        );
    }
    PROFILE.set(p).ok();
    let cmd = a.pos.first().map(String::as_str).unwrap_or("help");
    let raw = a.has("json");
    let show = |v: Value| {
        if raw {
            println!("{v}")
        } else {
            print(data(&v))
        }
    };
    match cmd {
        "login" => login(a.has("operate"), !a.has("no-open")).await,
        "logout" => {
            let _ = fs::remove_file(path());
            println!(
                "ok: sesión «{}» borrada (en belo el acceso dura 15 min más)",
                profile()
            )
        }
        "use" => {
            let n = a.arg(1, "perfil");
            if !valid_profile(n) || !profiles_dir().join(format!("{n}.json")).exists() {
                die(
                    &format!("no existe el perfil «{n}»"),
                    "belo profiles · o belo login --profile NOMBRE",
                );
            }
            let _ = fs::create_dir_all(profiles_dir());
            fs::write(profiles_dir().join("active"), n).unwrap_or_else(|e| die(&e.to_string(), ""));
            println!("ok: cuenta activa «{n}»");
        }
        "profiles" => {
            let mut names: Vec<String> = fs::read_dir(profiles_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    e.file_name()
                        .to_str()?
                        .strip_suffix(".json")
                        .map(String::from)
                })
                .collect();
            names.sort();
            if names.is_empty() {
                println!("sin perfiles: belo login [--profile NOMBRE]");
            }
            for n in names {
                let v: Value = fs::read_to_string(profiles_dir().join(format!("{n}.json")))
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                let mode = if v["scope"]
                    .as_str()
                    .is_some_and(|s| s.contains("transfers:initiate"))
                {
                    "operar"
                } else {
                    "consultar"
                };
                let state = if v["refresh"].is_string() || v["exp"].as_u64().unwrap_or(0) > now() {
                    mode
                } else {
                    "sin sesión"
                };
                let mark = if n == profile() { "*" } else { " " };
                println!("{mark} {n}\t{state}");
            }
        }
        "tools" => {
            let v = rpc("tools/list", json!({}))
                .await
                .unwrap_or_else(|e| wallet_die(e));
            let tools = v["result"]["tools"].as_array().cloned().unwrap_or_default();
            if raw {
                return println!("{}", v["result"]); // lo que un MCP carga en contexto: sirve para medir
            }
            match a.pos.get(1) {
                Some(n) => match tools.iter().find(|t| t["name"] == n.as_str()) {
                    Some(t) => println!("{}", compact(t).unwrap_or_default()),
                    None => die("no existe ese tool", "belo tools"),
                },
                None => tools.iter().for_each(|t| {
                    let d = t["description"].as_str().unwrap_or("");
                    println!(
                        "{} — {}",
                        t["name"].as_str().unwrap_or(""),
                        d.split(". ").next().unwrap_or(d).trim()
                    );
                }),
            }
        }
        "call" => {
            let args = a
                .pos
                .get(2)
                .map(|j| {
                    serde_json::from_str(j)
                        .unwrap_or_else(|e| die(&format!("json inválido: {e}"), ""))
                })
                .unwrap_or(json!({}));
            show(call(a.arg(1, "tool"), args).await)
        }
        "balances" => {
            let v = call("belo_get_balances", json!({})).await;
            if raw || a.has("all") {
                return show(v);
            }
            let zero = |x: &Value| {
                x["available"]
                    .as_str()
                    .is_none_or(|s| s.trim_start_matches(['0', '.']).is_empty())
            };
            let list: Vec<Value> = data(&v)
                .as_array()
                .into_iter()
                .flatten()
                .filter(|x| !zero(x))
                .cloned()
                .collect();
            if list.is_empty() {
                println!("sin saldo en ninguna moneda (--all para ver todas)")
            }
            print(&Value::Array(list));
        }
        "txs" => show(
            call(
                "belo_list_transactions",
                a.opts(&[
                    ("currency", "currency"),
                    ("type", "type"),
                    ("from", "from"),
                    ("to", "to"),
                    ("limit", "limit"),
                    ("page", "page"),
                ]),
            )
            .await,
        ),
        "tx" => {
            let id = a.arg(1, "id");
            if a.has("wait") {
                wait_tx(
                    id,
                    a.flags
                        .get("timeout")
                        .and_then(|t| t.parse().ok())
                        .unwrap_or(900),
                )
                .await
            }
            show(call("belo_get_transaction", json!({"transactionId": id})).await)
        }
        "contacts" => {
            let mut o = a.opts(&[("address-type", "addressType")]);
            if let Some(q) = a.pos.get(1) {
                o["search"] = json!(q)
            }
            show(call("belo_list_contacts", o).await)
        }
        "contact" => show(call("belo_get_contact", json!({"contactId": a.arg(1, "id")})).await),
        "networks" => show(
            call(
                "belo_get_transfer_networks",
                json!({"currency": a.arg(1, "moneda")}),
            )
            .await,
        ),
        "deposit" => show(
            call(
                "belo_get_deposit_addresses",
                a.pos
                    .get(1)
                    .map(|c| json!({"currency": c}))
                    .unwrap_or(json!({})),
            )
            .await,
        ),
        "vaults" => show(call("belo_list_vaults", json!({})).await),
        "send" => {
            let (addr, amount, cur) = (a.arg(1, "destino"), a.arg(2, "monto"), a.arg(3, "moneda"));
            let ty = a
                .flags
                .get("type")
                .map(String::as_str)
                .or_else(|| address_type(addr))
                .unwrap_or_else(|| {
                    die(
                        "no sé si el destino es BELOTAG, ALIAS o una red cripto",
                        "repetí con --type BELOTAG|ALIAS|<red de `belo networks <moneda>`>",
                    )
                });
            let mut args = json!({"address": addr, "addressType": ty.to_uppercase(), "currency": cur, "quoteAmount": amount});
            if let Some(q) = a.flags.get("quote-currency") {
                args["quoteCurrency"] = json!(q)
            }
            quote_out(&call("belo_preview_transfer", args).await, "transfer")
        }
        "swap" => {
            let (pair, side, amount) = (
                a.arg(1, "PAR"),
                a.arg(2, "BUY|SELL").to_uppercase(),
                a.arg(3, "monto"),
            );
            let qc = a
                .flags
                .get("in")
                .cloned()
                .unwrap_or_else(|| pair.split('/').next().unwrap_or(pair).into());
            quote_out(&call("belo_preview_swap", json!({"pairCode": pair, "type": side, "quoteAmount": amount, "quoteCurrency": qc})).await, "swap")
        }
        "pix" => quote_out(
            &call(
                "belo_preview_pix_payout",
                json!({"address": a.arg(1, "clave"), "amount": a.arg(2, "monto_brl")}),
            )
            .await,
            "pix",
        ),
        "confirm" => {
            let (kind, id) = (a.arg(1, "transfer|swap|pix"), a.arg(2, "id"));
            let tool = match kind {
                "transfer" => "belo_confirm_transfer",
                "swap" => "belo_confirm_swap",
                "pix" => "belo_confirm_pix_payout",
                _ => die("tipo inválido", "belo confirm <transfer|swap|pix> <id>"),
            };
            let v = call(tool, json!({"transactionId": id, "waitForApproval": false})).await;
            if raw {
                println!("{v}")
            } else {
                println!("status: {}", status_of(&v));
                if let Some(l) = find_https(&v) {
                    println!("approve: {l}  (pasáselo a la persona; no lo abras vos)")
                }
            }
            println!("next: belo tx {id} --wait");
        }
        "help" | "-h" | "--help" => println!("{HELP}"),
        c => die(&format!("comando desconocido: {c}"), "belo help"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_and_infers_only_unambiguous_destinations() {
        let v = json!({"a": null, "b": "", "c": [], "d": {"e": null}, "f": "1.00", "g": [{"h": null, "i": 0}]});
        assert_eq!(compact(&v).unwrap(), json!({"f": "1.00", "g": [{"i": 0}]}));
        assert_eq!(address_type("ana@mail.com"), Some("EMAIL"));
        assert_eq!(address_type("0000003100010000000001"), Some("CVU"));
        assert_eq!(address_type("2850590940090418135201"), Some("CBU"));
        assert_eq!(address_type("mi.alias.belo"), None);
        assert_eq!(address_type("@lucas"), None);
        assert!(valid_profile("empresa_2") && valid_profile("personal-ar"));
        assert!(!valid_profile("../x") && !valid_profile("") && !valid_profile("a b"));
        let a = Args::parse(
            ["send", "x", "--json", "--type", "alias", "1.00"]
                .map(String::from)
                .into_iter(),
        );
        assert_eq!(a.pos, ["send", "x", "1.00"]);
        assert!(a.has("json"));
        assert_eq!(a.flags["type"], "alias");
    }
}
