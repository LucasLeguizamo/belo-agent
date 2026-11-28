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

pub enum Store {
    Mem(Box<Mutex<Mem>>),
    Redis { url: String, token: String },
}

pub struct Mem {
    st: AppState,
    hist: HashMap<String, Vec<Value>>,
    exec: std::collections::HashSet<u64>,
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
                return Ok(f(&mut m.st));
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

    /// Antes de mover plata: `SET exec:{id} 1 NX EX 900`. false = otro ya lo está haciendo (o ya lo hizo).
    pub async fn claim_exec(&self, id: u64) -> Result<bool, String> {
        let (url, token) = match self {
            Store::Mem(m) => return Ok(m.lock().await.exec.insert(id)),
            Store::Redis { url, token } => (url, token),
        };
        let key = format!("belo-agent:exec:{id}");
        let r = cmd(url, token, json!(["SET", key, "1", "NX", "EX", EXEC_TTL])).await?;
        Ok(!r.is_null())
    }

    /// Si la ejecución falló sin mover plata, se libera para poder reintentar.
    pub async fn release_exec(&self, id: u64) {
        match self {
            Store::Mem(m) => {
                m.lock().await.exec.remove(&id);
            }
            Store::Redis { url, token } => {
                let _ = cmd(url, token, json!(["DEL", format!("belo-agent:exec:{id}")])).await;
            }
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
    use crate::belo::Wallet;

    #[tokio::test]
    async fn mem_store_mutates_and_keeps_chats_apart() {
        let s = Store::mem(AppState::from_env());
        s.with(|st| st.spent_cents = 5).await.unwrap();
        assert_eq!(s.with(|st| st.spent_cents).await.unwrap(), 5);
        s.hist_push("a", json!("hola")).await.unwrap();
        assert_eq!(s.hist("a").await.unwrap().len(), 1);
        assert!(s.hist("b").await.unwrap().is_empty());
        assert!(s.claim_exec(1).await.unwrap());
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
                quantity: 1,
                total_cop: 40_000,
                total_cents: 1_000,
            },
            "x".into(),
        );
        let back: AppState = serde_json::from_str(&serde_json::to_string(&st).unwrap()).unwrap();
        assert_eq!(back.proposals.len(), 1);
        assert_eq!(back.next_id, 1);
        assert_eq!(back.wallet.balance(), st.wallet.balance());
    }
}
