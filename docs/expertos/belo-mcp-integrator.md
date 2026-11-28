# belo-mcp-integrator: diagnóstico (27-nov-2026)

> **Reporte histórico.** Las referencias `archivo:línea` son del código del commit [`8a759d7`](https://github.com/LucasLeguizamo/belo-agent/tree/8a759d7), antes de la capa de reglas. Ese código ya no existe así: `src/main.rs` pasó a `src/lib.rs` (router), `src/engine.rs` (núcleo), `src/mcp.rs`, `src/store.rs` y `src/belo_real.rs`. El producto giró a **capa de reglas agnóstica** (MCP propio para cualquier agente), ver PRD #3 y [plan.md](plan.md).
>
> Estado: el cobro en dos pasos y asíncrono está en #23 (`Status::Quoting/AwaitingBelo/Review`, `engine::refresh`). El saldo real sale de `belo_get_balances`. Cliente MCP hecho a mano (sin `rmcp`), en `src/belo_real.rs`. Spec real de los tools en [../belo-mcp.md](../belo-mcp.md).

## 1. Hallazgos

- **El cobro es sincrónico y de un paso; belo real es de dos pasos y asincrónico.** `Wallet::charge` descuenta y devuelve el id de la operación en la misma llamada (`src/belo.rs:17-23`). `execute` cobra y suma `spent_cents` en la misma función (`src/agent.rs:177-197`, suma en `:186`). En belo real hay que pedir una cotización, mandar a la persona al link de aprobación, esperar a que confirme con el código del correo y tratar el vencimiento a los 15 min (`docs/belo-mcp.md:7`). Hoy no existe ningún estado entre "pendiente" y "comprada".
- **"Auto" ejecuta sin humano** (`src/agent.rs:159`). Con belo real eso no se puede: toda operación pasa por el código del correo. Así que "Auto" va a significar "pide la cotización sin preguntar en el panel", y la persona igual confirma en belo.
- **El saldo y la tasa son inventados.** `usdc_cents: 15_000` (`src/main.rs:134`). `COP_PER_USD` viene del entorno, 4000 por defecto (`src/main.rs:131`), y lo usan `cop_to_cents` (`src/agent.rs:142`) y la regla de saldo (`src/agent.rs:158`). El saldo real tiene que salir de una tool "Consultar" de belo antes de evaluar.
- **El Mutex se mantiene tomado durante todo el chat** (`src/main.rs:102-105`). Si el agente se queda esperando la confirmación de belo con el lock tomado, el panel no puede aprobar nada. La espera tiene que correr en una tarea de tokio aparte, sin el lock.
- **Metadatos OAuth públicos: NO se pudieron leer.** `GET https://b2b.belo.app/.well-known/oauth-protected-resource` y `/.well-known/oauth-authorization-server` (también `/` y `POST /mcp`) devuelven **403 de Cloudflare, "Sorry, you have been blocked"**, desde esta máquina y red (cf-ray `…-BOG`). No intenté saltear el bloqueo. Riesgo para la demo: un cliente MCP en Rust con `reqwest` puede chocar con el mismo WAF.
- El MCP de belo no está configurado en Claude Code (`claude mcp list` no lo muestra), así que no hay `tools/list` todavía.

## 2. Recomendación (en orden)

1. **Trait chico con dos implementaciones** (Sim queda como fallback y para los tests). La versión simulada confirma enseguida, o cuando tocás un botón en el panel:
   ```rust
   trait Wallet {
       async fn balance_cents(&self) -> Result<i64>;                    // Consultar
       async fn quote(&self, p: &Proposal, dest: &Dest) -> Result<Quote>; // Operar, paso 1
       async fn status(&self, q: &Quote) -> Result<QuoteStatus>;        // Pending|Confirmed{tx}|Expired|Failed
   }
   struct Quote { id: String, approval_url: String, expires_at: u64, fee_cents: i64 }
   ```
   Los nombres reales de las tools salen de `tools/list`, no los invento.
2. **Nuevo estado `AwaitingBelo(Quote)`**: el panel muestra el link y la cuenta regresiva de 15 min. `spent_cents` se suma **solo** cuando la operación queda en `Confirmed`. Si vence, la propuesta se vuelve a cotizar una vez. Tope: 1 cotización viva por propuesta, que sirve de control de idempotencia.
3. **Las reglas se evalúan antes de cotizar**, con el saldo real. El destino y el monto los fija el servidor, nunca el modelo.
4. **Cómo se paga la entrada de FreeTicket (COP).** El MCP no paga con tarjeta ni en COP: puede transferir a belo (belotag o mail), a CVU/alias o a una dirección cripto, y también convertir o retirar por pix.
   - **Demo:** transferir USDC a un **belotag "caja FreeTicket" del equipo**, que queda fijo en la config, por un monto chico (≈1 USDC). Cuando queda confirmada, se crea la orden con `POST /api/public/orders` y se marca pagada por fuera (el comercio recibió en belo).
   - **Producción:** que FreeTicket acepte USDC en belo como medio de pago. La orden queda reservada con una referencia y se concilia con los movimientos de la cuenta que recibe.
   - Alternativa sin MCP para mover la plata: el `checkoutUrl` de MercadoPago pagado con la tarjeta belo (`src/agent.rs:187`). Funciona, pero lo paga la persona, no el agente.
   - Mostrar siempre COP, la tasa y la comisión de belo de la cotización.
5. **Cliente MCP**: Streamable HTTP + OAuth con registro dinámico y PKCE, con redirect a `localhost:8787`. Lo decide rust-agent-engineer (crate `rmcp` con auth, o hacerlo a mano). Token solo en memoria o en `.env` ignorado por git.

## 3. Qué necesito

- **De la persona:** en una red que no esté bloqueada, `claude mcp add --transport http belo https://b2b.belo.app/mcp`, autenticar con "Operar" tildado y pasar la salida de `tools/list` (nombres y esquemas) y de los dos `.well-known`. Además: confirmar si se puede pagar en COP o convertir a COP, cómo "se entera solo" el agente (¿una tool de estado? ¿notificación?), y tener un segundo belotag del equipo como destino. También preguntarle a belo por el 403 de Cloudflare.
- **De rust-agent-engineer:** el trait async, la espera en una tarea de tokio sin el lock (`src/main.rs:102`) y el cliente MCP con OAuth.
- **De agent-money-safety:** validar la allowlist del destino, la idempotencia de la cotización y que "Auto" pase igual por el código de belo.
- **De hackathon-demo-lead:** plan B con `SimWallet` si hay 403, 429 o falla el login. El guion tiene que incluir el paso del código por correo (~30 s).
