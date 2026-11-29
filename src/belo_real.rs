//! belo real: cliente del MCP de belo (Streamable HTTP) con OAuth 2.1 (registro dinámico + PKCE).
//! El token se guarda cifrado (ChaCha20-Poly1305, clave `BELO_TOKEN_KEY`) en el store; nunca en logs.
use crate::belo::{classify, now, BeloApi, WalletError};
use crate::store::Store;
use base64::{
    engine::general_purpose::STANDARD as B64, engine::general_purpose::URL_SAFE_NO_PAD as B64URL,
    Engine,
};
use chacha20poly1305::aead::{rand_core::RngCore, Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::ChaCha20Poly1305;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const AUTH: &str = "https://bifrost.belo.app";
const RESOURCE: &str = "https://b2b.belo.app";
/// Solo lo necesario: saldo, estado de operaciones, transferir y convertir. Nada de pix ni tarjetas.
const SCOPES: &str =
    "offline_access account:read transactions:read transfers:initiate vaults:read swaps:execute";
const TOKEN_KEY: &str = "belo-agent:belo:token";
const CLIENT_KEY: &str = "belo-agent:belo:client";

pub fn mcp_url() -> String {
    std::env::var("BELO_MCP_URL").unwrap_or_else(|_| format!("{RESOURCE}/mcp"))
}

/// URL pública del servicio (para el redirect de OAuth).
pub fn public_url() -> String {
    if let Ok(u) = std::env::var("PUBLIC_URL") {
        return u.trim_end_matches('/').into();
    }
    if let Ok(h) = std::env::var("VERCEL_PROJECT_PRODUCTION_URL") {
        return format!("https://{h}");
    }
    if let Ok(u) = std::env::var("RENDER_EXTERNAL_URL") {
        return u.trim_end_matches('/').into();
    }
    format!(
        "http://localhost:{}",
        std::env::var("PORT").unwrap_or_else(|_| "8787".into())
    )
}

fn redirect_uri() -> String {
    format!("{}/api/belo/callback", public_url())
}

fn cipher() -> Result<ChaCha20Poly1305, String> {
    let k = std::env::var("BELO_TOKEN_KEY")
        .map_err(|_| "Falta BELO_TOKEN_KEY (openssl rand -base64 32)".to_string())?;
    let k = B64
        .decode(k.trim())
        .map_err(|_| "BELO_TOKEN_KEY tiene que ser base64".to_string())?;
    ChaCha20Poly1305::new_from_slice(&k)
        .map_err(|_| "BELO_TOKEN_KEY tiene que tener 32 bytes".into())
}

pub fn check_key() -> Result<(), String> {
    cipher().map(|_| ())
}

pub fn seal(plain: &str) -> Result<String, String> {
    let c = cipher()?;
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ct = c
        .encrypt(&nonce, plain.as_bytes())
        .map_err(|_| "no se pudo cifrar".to_string())?;
    Ok(B64.encode([nonce.as_slice(), &ct].concat()))
}

pub fn open(sealed: &str) -> Result<String, String> {
    let raw = B64
        .decode(sealed)
        .map_err(|_| "token guardado corrupto".to_string())?;
    if raw.len() < 12 {
        return Err("token guardado corrupto".into());
    }
    let (nonce, ct) = raw.split_at(12);
    let pt = cipher()?
        .decrypt(nonce.into(), ct)
        .map_err(|_| "no se pudo descifrar el token (¿cambió BELO_TOKEN_KEY?)".to_string())?;
    String::from_utf8(pt).map_err(|e| e.to_string())
}

fn rand_b64(n: usize) -> String {
    let mut b = vec![0u8; n];
    OsRng.fill_bytes(&mut b);
    B64URL.encode(b)
}

pub fn pkce_challenge(verifier: &str) -> String {
    B64URL.encode(Sha256::digest(verifier.as_bytes()))
}

#[derive(Serialize, Deserialize)]
struct Tok {
    access: String,
    refresh: Option<String>,
    exp: u64,
}

/// Cliente OAuth registrado para nuestro redirect (se registra una vez y se reusa).
async fn client_id(st: &Store) -> Result<String, String> {
    let redirect = redirect_uri();
    if let Some(j) = st.kv_get(CLIENT_KEY).await? {
        let v: Value = serde_json::from_str(&j).unwrap_or_default();
        if v["redirect"] == redirect.as_str() {
            if let Some(id) = v["client_id"].as_str() {
                return Ok(id.into());
            }
        }
    }
    let res = crate::http()
        .post(format!("{AUTH}/oauth/register"))
        .json(
            &json!({"client_name": "belo-agent", "redirect_uris": [redirect],
                      "grant_types": ["authorization_code", "refresh_token"],
                      "response_types": ["code"], "token_endpoint_auth_method": "none"}),
        )
        .send()
        .await
        .map_err(|e| format!("belo (registro): {e}"))?;
    let code = res.status();
    let v: Value = res.json().await.unwrap_or_default();
    let id = v["client_id"]
        .as_str()
        .ok_or_else(|| format!("belo rechazó el registro del cliente ({code})"))?
        .to_string();
    st.kv_set(
        CLIENT_KEY,
        &json!({"redirect": redirect, "client_id": id}).to_string(),
        None,
    )
    .await?;
    Ok(id)
}

/// Link de login de belo. El `state` y el verificador PKCE quedan 10 min en el store.
pub async fn connect_url(st: &Store) -> Result<String, String> {
    let cid = client_id(st).await?;
    let (verifier, state) = (rand_b64(32), rand_b64(16));
    st.kv_set(
        &format!("belo-agent:belo:oauth:{state}"),
        &verifier,
        Some(600),
    )
    .await?;
    let u = reqwest::Url::parse_with_params(
        &format!("{AUTH}/oauth/authorize"),
        &[
            ("response_type", "code"),
            ("client_id", &cid),
            ("redirect_uri", &redirect_uri()),
            ("code_challenge", &pkce_challenge(&verifier)),
            ("code_challenge_method", "S256"),
            ("state", &state),
            ("scope", SCOPES),
            ("resource", RESOURCE),
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(u.into())
}

async fn token_req(form: &[(&str, &str)]) -> Result<Tok, String> {
    let res = crate::http()
        .post(format!("{AUTH}/oauth/token"))
        .form(form)
        .send()
        .await
        .map_err(|e| format!("belo (token): {e}"))?;
    let code = res.status();
    let v: Value = res.json().await.unwrap_or_default();
    let access = v["access_token"]
        .as_str()
        .ok_or_else(|| format!("belo no entregó el token ({code}): {}", v["error"]))?;
    Ok(Tok {
        access: access.into(),
        refresh: v["refresh_token"].as_str().map(Into::into),
        exp: now() + v["expires_in"].as_u64().unwrap_or(3600),
    })
}

async fn save(st: &Store, t: &Tok) -> Result<(), String> {
    let doc = serde_json::to_string(t).map_err(|e| e.to_string())?;
    st.kv_set(TOKEN_KEY, &seal(&doc)?, None).await
}

/// Vuelta del login de belo: canjea el código (con el verificador PKCE) y guarda el token cifrado.
pub async fn callback(st: &Store, code: &str, state: &str) -> Result<(), String> {
    let verifier = st
        .kv_take(&format!("belo-agent:belo:oauth:{state}"))
        .await?
        .ok_or("El login venció o no salió de este panel: tocá «Conectar belo» de nuevo")?;
    let cid = client_id(st).await?;
    let t = token_req(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &redirect_uri()),
        ("client_id", &cid),
        ("code_verifier", &verifier),
        ("resource", RESOURCE),
    ])
    .await?;
    save(st, &t).await
}

pub async fn connected(st: &Store) -> bool {
    matches!(st.kv_get(TOKEN_KEY).await, Ok(Some(_)))
}

/// Token vigente; se renueva solo con el refresh token si está por vencer.
async fn access_token(st: &Store) -> Result<String, WalletError> {
    let sealed = st
        .kv_get(TOKEN_KEY)
        .await
        .map_err(WalletError::Ambiguous)?
        .ok_or(WalletError::NotConnected)?;
    let t: Tok = open(&sealed)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or(WalletError::NotConnected)?;
    if t.exp > now() + 60 {
        return Ok(t.access);
    }
    // Un solo renovador a la vez entre instancias (el refresh token puede rotar).
    let lock = "belo-refresh";
    if !st.claim_exec(lock).await.map_err(WalletError::Ambiguous)? {
        return Err(WalletError::Ambiguous(
            "se está renovando la sesión de belo, probá en unos segundos".into(),
        ));
    }
    let r = renew(st, t).await;
    st.release_exec(lock).await;
    r
}

async fn renew(st: &Store, stale: Tok) -> Result<String, WalletError> {
    // Otra instancia pudo renovar mientras esperábamos.
    if let Some(t) = st
        .kv_get(TOKEN_KEY)
        .await
        .map_err(WalletError::Ambiguous)?
        .and_then(|s| open(&s).ok())
        .and_then(|s| serde_json::from_str::<Tok>(&s).ok())
    {
        if t.exp > now() + 60 {
            return Ok(t.access);
        }
    }
    let refresh = stale.refresh.ok_or(WalletError::NotConnected)?;
    let cid = client_id(st).await.map_err(WalletError::Ambiguous)?;
    let mut n = token_req(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &refresh),
        ("client_id", &cid),
        ("resource", RESOURCE),
    ])
    .await
    // Solo un refresh inválido obliga a reconectar; lo demás (red, 5xx) es transitorio.
    .map_err(|e| {
        if e.contains("invalid_grant") {
            WalletError::NotConnected
        } else {
            WalletError::Ambiguous(e)
        }
    })?;
    n.refresh = n.refresh.or(Some(refresh));
    save(st, &n).await.map_err(WalletError::Ambiguous)?;
    Ok(n.access)
}

pub struct HttpMcp {
    store: Arc<Store>,
    url: String,
    /// `Mcp-Session-Id` del initialize (por instancia).
    session: tokio::sync::Mutex<Option<String>>,
}

impl HttpMcp {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            url: mcp_url(),
            session: Default::default(),
        }
    }

    async fn post(
        &self,
        tok: &str,
        sid: Option<&str>,
        msg: Value,
    ) -> Result<(u16, Option<String>, Value), WalletError> {
        let mut r = crate::http()
            .post(&self.url)
            .bearer_auth(tok)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18")
            .timeout(std::time::Duration::from_secs(20))
            .json(&msg);
        if let Some(s) = sid.filter(|s| !s.is_empty()) {
            r = r.header("mcp-session-id", s);
        }
        let res = r
            .send()
            .await
            .map_err(|e| WalletError::Ambiguous(format!("red: {e}")))?;
        let code = res.status().as_u16();
        let sid = res
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let sse = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.starts_with("text/event-stream"));
        let text = res
            .text()
            .await
            .map_err(|e| WalletError::Ambiguous(e.to_string()))?;
        match code {
            401 => return Err(WalletError::NotConnected),
            403 if text.contains("<html") || text.to_lowercase().contains("cloudflare") => {
                return Err(WalletError::Blocked)
            }
            403 => return Err(WalletError::NoPermission),
            429 => return Err(WalletError::RateLimited),
            500.. => return Err(WalletError::Ambiguous(format!("belo respondió {code}"))),
            _ => {}
        }
        Ok((code, sid, parse_body(&text, sse)))
    }

    async fn session(&self, tok: &str) -> Result<String, WalletError> {
        let mut s = self.session.lock().await;
        if let Some(id) = &*s {
            return Ok(id.clone());
        }
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "belo-agent", "version": env!("CARGO_PKG_VERSION")}}});
        let (_, sid, _) = self.post(tok, None, init).await?;
        let sid = sid.unwrap_or_default();
        self.post(
            tok,
            Some(&sid),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await?;
        *s = Some(sid.clone());
        Ok(sid)
    }
}

/// Respuesta JSON directa o un stream SSE: se queda con el mensaje que trae `id`.
pub fn parse_body(text: &str, sse: bool) -> Value {
    if !sse {
        return serde_json::from_str(text).unwrap_or(Value::Null);
    }
    text.lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .rfind(|v| v.get("id").is_some())
        .unwrap_or(Value::Null)
}

/// Resultado de `tools/call` → JSON del tool o error tipado.
pub fn tool_result(v: &Value) -> Result<Value, WalletError> {
    if let Some(m) = v["error"]["message"].as_str() {
        return Err(classify(m));
    }
    let r = &v["result"];
    if r.is_null() {
        return Err(WalletError::Ambiguous("respuesta vacía de belo".into()));
    }
    let text = r["content"][0]["text"].as_str().unwrap_or("");
    if r["isError"] == true {
        return Err(classify(text));
    }
    if r["structuredContent"].is_object() {
        return Ok(r["structuredContent"].clone());
    }
    Ok(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.into())))
}

impl BeloApi for HttpMcp {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, WalletError> {
        let tok = access_token(&self.store).await?;
        let msg = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                         "params": {"name": tool, "arguments": args}});
        for retry in [true, false] {
            let sid = self.session(&tok).await?;
            let (code, _, v) = self.post(&tok, Some(&sid), msg.clone()).await?;
            if retry && (code == 404 || code == 400) {
                *self.session.lock().await = None; // sesión vencida: initialize de nuevo
                continue;
            }
            return tool_result(&v);
        }
        Err(WalletError::Ambiguous("belo no aceptó la sesión".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_sealed_and_pkce_is_s256() {
        std::env::set_var("BELO_TOKEN_KEY", B64.encode([7u8; 32]));
        let s = seal("secreto-de-belo").unwrap();
        assert!(!s.contains("secreto"));
        assert_ne!(seal("secreto-de-belo").unwrap(), s, "nonce aleatorio");
        assert_eq!(open(&s).unwrap(), "secreto-de-belo");
        assert!(open("basura").is_err());
        // S256 = base64url(sha256(verifier)) sin padding (vector calculado con hashlib)
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K1uQ7KUJ9WgtWg4TPMsc0pg6wg"),
            "Pu-to0iJmGjhM9aGB28waEz_7HljqeS4Jo0A-3TlLSk"
        );
    }

    #[test]
    fn reads_tool_results_and_sse() {
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"{\\\"data\\\":{\\\"status\\\":\\\"success\\\"}}\"}],\"isError\":false}}\n\n";
        let v = parse_body(sse, true);
        assert_eq!(tool_result(&v).unwrap()["data"]["status"], "success");
        let err = json!({"result": {"content": [{"type": "text", "text": "insufficient_scope"}], "isError": true}});
        assert_eq!(tool_result(&err).unwrap_err(), WalletError::NoPermission);
        assert!(matches!(
            tool_result(&Value::Null),
            Err(WalletError::Ambiguous(_))
        ));
    }

    #[tokio::test]
    async fn oauth_state_is_single_use() {
        let st = Store::mem(crate::engine::AppState::from_env());
        assert!(!connected(&st).await);
        // un state desconocido (o ya usado) no canjea nada
        let e = callback(&st, "code", "no-existe").await.unwrap_err();
        assert!(e.contains("Conectar belo"));
    }
}
