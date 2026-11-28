//! Dónde vive el estado: Upstash Redis por REST (Vercel) o memoria (`cargo run` sin config).
//! Cada operación es cargar → mutar → guardar, bajo un lock corto en Redis.
// ponytail: un solo documento de estado (una sola persona); varias cuentas = una clave por usuario.
use crate::engine::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::sync::Mutex;

const STATE: &str = "belo-agent:state";
const LOCK: &str = "belo-agent:lock";
const HIST_TTL: &str = "86400"; // el chat se olvida a las 24 h
const EXEC_TTL: &str = "900"; // = vencimiento de la cotización de belo (15 min)
/// Mensajes de chat por sesión.
pub const MAX_HIST: usize = 60;

/// Recorta el historial a MAX_HIST sin romper pares tool_use/tool_result:
/// tiene que empezar en un mensaje de texto del usuario.
pub fn trim_hist(h: &mut Vec<Value>) {
    if h.len() <= MAX_HIST {
        return;
    }
    let from = h.len() - MAX_HIST;
    let start = (from..h.len())
        .find(|&i| h[i]["role"] == "user" && h[i]["content"].is_string())
        .unwrap_or(h.len());
    h.drain(..start);
}

pub enum Store {
    Mem(Box<Mutex<Mem>>),
    Redis { url: String, token: String },
}

pub struct Mem {
    st: AppState,
    hist: HashMap<String, Vec<Value>>,
    exec: std::collections::HashSet<String>,
    kv: HashMap<String, String>,
    /// Rate limit: (clave, minuto) → pedidos.
    hits: HashMap<(String, u64), u64>,
    /// Tests: la próxima carga del estado falla (simula Upstash caído).
    pub fail_next_load: bool,
}

fn env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
}

impl Store {
    pub fn mem(st: AppState) -> Self {
        Store::Mem(Box::new(Mutex::new(Mem {
            st,
            hist: HashMap::new(),
            exec: Default::default(),
            kv: HashMap::new(),
            hits: HashMap::new(),
            fail_next_load: false,
        })))
    }

    /// Solo Upstash sirve para mover plata en serverless: la memoria no se comparte entre instancias.
    pub fn is_durable(&self) -> bool {
        matches!(self, Store::Redis { .. })
    }

    pub fn from_env() -> Self {
        match (
            env(&["KV_REST_API_URL", "UPSTASH_REDIS_REST_URL"]),
            env(&["KV_REST_API_TOKEN", "UPSTASH_REDIS_REST_TOKEN"]),
        ) {
            (Some(url), Some(token)) => Store::Redis { url, token },
            _ => {
                if std::env::var_os("VERCEL").is_some() {
                    eprintln!("AVISO: sin Upstash el estado vive en memoria y se pierde entre invocaciones.");
                }
                Store::mem(AppState::from_env())
            }
        }
    }

    /// Cargar → mutar → guardar. La closure es síncrona: nunca se espera la red con el estado tomado.
    pub async fn with<R>(&self, f: impl FnOnce(&mut AppState) -> R) -> Result<R, String> {
        let (url, token) = match self {
            Store::Mem(m) => {
                let mut m = m.lock().await;
                if std::mem::take(&mut m.fail_next_load) {
                    return Err("Upstash: fallo simulado".into());
                }
                let r = f(&mut m.st);
                m.st.prune();
                return Ok(r);
            }
            Store::Redis { url, token } => (url, token),
        };
        let nonce = acquire(url, token).await?;
        let out = async {
            let mut st = match cmd(url, token, json!(["GET", STATE])).await? {
                Value::String(s) => serde_json::from_str(&s).map_err(|e| e.to_string())?,
                _ => AppState::from_env(),
            };
            st.apply_env();
            let r = f(&mut st);
            st.prune();
            let doc = serde_json::to_string(&st).map_err(|e| e.to_string())?;
            cmd(url, token, json!(["SET", STATE, doc])).await?;
            Ok(r)
        }
        .await;
        // Solo borra el lock si sigue siendo nuestro (si venció, no pisa el de otro).
        let script = "if redis.call('get',KEYS[1])==ARGV[1] then return redis.call('del',KEYS[1]) end return 0";
        let _ = cmd(url, token, json!(["EVAL", script, "1", LOCK, nonce])).await;
        out
    }

    /// Antes de mover plata: `SET exec:{key} 1 NX EX 900`. false = otro ya lo está haciendo (o ya lo hizo).
    pub async fn claim_exec(&self, key: &str) -> Result<bool, String> {
        let (url, token) = match self {
            Store::Mem(m) => return Ok(m.lock().await.exec.insert(key.into())),
            Store::Redis { url, token } => (url, token),
        };
        let k = format!("belo-agent:exec:{key}");
        let r = cmd(url, token, json!(["SET", k, "1", "NX", "EX", EXEC_TTL])).await?;
        Ok(!r.is_null())
    }

    /// Si la ejecución falló sin mover plata, se libera para poder reintentar.
    pub async fn release_exec(&self, key: &str) {
        match self {
            Store::Mem(m) => {
                m.lock().await.exec.remove(key);
            }
            Store::Redis { url, token } => {
                let _ = cmd(url, token, json!(["DEL", format!("belo-agent:exec:{key}")])).await;
            }
        }
    }

    /// Valores sueltos (token de belo cifrado, cliente OAuth, state de login).
    pub async fn kv_get(&self, k: &str) -> Result<Option<String>, String> {
        match self {
            Store::Mem(m) => Ok(m.lock().await.kv.get(k).cloned()),
            Store::Redis { url, token } => Ok(cmd(url, token, json!(["GET", k]))
                .await?
                .as_str()
                .map(String::from)),
        }
    }

    // ponytail: en memoria el TTL se ignora (solo local/tests).
    pub async fn kv_set(&self, k: &str, v: &str, ttl_secs: Option<u64>) -> Result<(), String> {
        match self {
            Store::Mem(m) => {
                m.lock().await.kv.insert(k.into(), v.into());
                Ok(())
            }
            Store::Redis { url, token } => {
                let args = match ttl_secs {
                    Some(t) => json!(["SET", k, v, "EX", t.to_string()]),
                    None => json!(["SET", k, v]),
                };
                cmd(url, token, args).await.map(|_| ())
            }
        }
    }

    /// Leer y borrar de una (un state de OAuth se usa una sola vez).
    pub async fn kv_take(&self, k: &str) -> Result<Option<String>, String> {
        match self {
            Store::Mem(m) => Ok(m.lock().await.kv.remove(k)),
            Store::Redis { url, token } => Ok(cmd(url, token, json!(["GETDEL", k]))
                .await?
                .as_str()
                .map(String::from)),
        }
    }

    pub async fn hist(&self, sid: &str) -> Result<Vec<Value>, String> {
        match self {
            Store::Mem(m) => Ok(m.lock().await.hist.get(sid).cloned().unwrap_or_default()),
            Store::Redis { url, token } => {
                match cmd(url, token, json!(["GET", format!("belo-agent:hist:{sid}")])).await? {
                    Value::String(s) => serde_json::from_str(&s).map_err(|e| e.to_string()),
                    _ => Ok(vec![]),
                }
            }
        }
    }

    pub async fn put_hist(&self, sid: &str, h: &[Value]) -> Result<(), String> {
        let mut h = h.to_vec();
        trim_hist(&mut h);
        let h = &h[..];
        match self {
            Store::Mem(m) => {
                m.lock().await.hist.insert(sid.into(), h.to_vec());
                Ok(())
            }
            Store::Redis { url, token } => {
                let doc = serde_json::to_string(h).map_err(|e| e.to_string())?;
                let key = format!("belo-agent:hist:{sid}");
                cmd(url, token, json!(["SET", key, doc, "EX", HIST_TTL]))
                    .await
                    .map(|_| ())
            }
        }
    }

    pub async fn hist_push(&self, sid: &str, msg: Value) -> Result<(), String> {
        let mut h = self.hist(sid).await?;
        h.push(msg);
        self.put_hist(sid, &h).await
    }
}

impl Store {
    /// Ventana fija de 1 minuto por clave. false = se pasó de `limit`.
    // ponytail: ventana fija (permite ráfagas de 2× en el borde); ventana deslizante si hace falta.
    pub async fn rate_ok(&self, key: &str, limit: u64) -> Result<bool, String> {
        let minute = crate::belo::now() / 60;
        let n = match self {
            Store::Mem(m) => {
                let mut m = m.lock().await;
                m.hits.retain(|(_, w), _| *w == minute);
                let n = m.hits.entry((key.to_string(), minute)).or_default();
                *n += 1;
                *n
            }
            Store::Redis { url, token } => {
                let k = format!("belo-agent:rl:{key}:{minute}");
                let n = cmd(url, token, json!(["INCR", k])).await?;
                let _ = cmd(url, token, json!(["EXPIRE", k, "120"])).await;
                n.as_u64().unwrap_or(0)
            }
        };
        Ok(n <= limit)
    }
}

/// Lock corto (10 s) con nonce; espera hasta ~5 s.
async fn acquire(url: &str, token: &str) -> Result<String, String> {
    let nonce = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    for _ in 0..100 {
        let got = cmd(url, token, json!(["SET", LOCK, nonce, "NX", "EX", "10"])).await?;
        if !got.is_null() {
            return Ok(nonce);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err("El estado está ocupado, probá de nuevo".into())
}

/// Un comando de Redis por la REST de Upstash: POST con el comando como arreglo JSON.
async fn cmd(url: &str, token: &str, args: Value) -> Result<Value, String> {
    let res = crate::http()
        .post(url)
        .bearer_auth(token)
        // por debajo del lock de 10 s: una llamada colgada no deja dos instancias escribiendo
        .timeout(std::time::Duration::from_secs(4))
        .json(&args)
        .send()
        .await
        .map_err(|e| format!("Upstash: {e}"))?;
    let body: Value = res.json().await.map_err(|e| format!("Upstash: {e}"))?;
    match body["error"].as_str() {
        Some(e) => Err(format!("Upstash: {e}")),
        None => Ok(body["result"].clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mem_store_mutates_and_keeps_chats_apart() {
        let s = Store::mem(AppState::from_env());
        s.with(|st| st.spent_cents = 5).await.unwrap();
        assert_eq!(s.with(|st| st.spent_cents).await.unwrap(), 5);
        s.hist_push("a", json!("hola")).await.unwrap();
        assert_eq!(s.hist("a").await.unwrap().len(), 1);
        assert!(s.hist("b").await.unwrap().is_empty());
        assert!(s.claim_exec("1").await.unwrap());
        assert!(!s.claim_exec("1").await.unwrap());
    }

    #[tokio::test]
    async fn rate_limit_and_hist_cap() {
        let s = Store::mem(AppState::from_env());
        for _ in 0..3 {
            assert!(s.rate_ok("Grok", 3).await.unwrap());
        }
        assert!(!s.rate_ok("Grok", 3).await.unwrap());
        assert!(s.rate_ok("Otro", 3).await.unwrap());

        let mut h = vec![];
        for i in 0..100 {
            h.push(json!({"role": "user", "content": format!("q{i}")}));
            h.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": i}]}));
            h.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": i}]}));
        }
        s.put_hist("a", &h).await.unwrap();
        let got = s.hist("a").await.unwrap();
        assert!(got.len() <= MAX_HIST);
        assert!(
            got[0]["content"].is_string(),
            "empieza en texto del usuario"
        );
    }

    #[test]
    fn state_roundtrips_through_json() {
        let mut st = AppState::from_env();
        st.submit(
            "Grok",
            crate::engine::Priced {
                event_name: "Show".into(),
                event_slug: "show".into(),
                starts_at: String::new(),
                ticket_type: "G".into(),
                ticket_type_id: "tt".into(),
                quantity: 1,
                total_cop: 40_000,
                total_cents: 1_000,
            },
            "x".into(),
            15_000,
        );
        let back: AppState = serde_json::from_str(&serde_json::to_string(&st).unwrap()).unwrap();
        assert_eq!(back.proposals.len(), 1);
        assert_eq!(back.next_id, 1);
        assert_eq!(back.wallet.balance(), st.wallet.balance());
        assert_eq!(back.proposals[0].ticket_type_id, "tt");
    }
}
