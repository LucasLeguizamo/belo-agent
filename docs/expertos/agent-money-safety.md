# agent-money-safety: diagnóstico antes de conectar belo real (27-nov-2026)

> **Reporte histórico.** Las referencias `archivo:línea` son del código del commit [`8a759d7`](https://github.com/LucasLeguizamo/belo-agent/tree/8a759d7), antes de la capa de reglas. Ese código ya no existe así: `src/main.rs` pasó a `src/lib.rs` (router), `src/engine.rs` (núcleo), `src/mcp.rs`, `src/store.rs` y `src/belo_real.rs`. El producto giró a **capa de reglas agnóstica** (MCP propio para cualquier agente), ver PRD #3 y [plan.md](plan.md).
>
> Estado de cada hallazgo:
> - H1 (0.0.0.0 sin auth): hecho en #1 (solo `127.0.0.1`) y #21 (`ADMIN_TOKEN`, cookie HttpOnly en #22).
> - H2 (aprobar sin re-evaluar): hecho en #21 (`AppState::approve` re-evalúa pausa, saldo y cantidad) y #23 (relee precio y tasa).
> - H3 (presupuesto sin pendientes): hecho en #21 (`AppState::inflight`).
> - H4 (montos ≤ 0, cantidades truncadas): hecho en #21 (`policy::evaluate`, `engine::parse_qty`).
> - H5 (idempotencia): hecho en #21 (dedupe en `AppState::submit`, clave exec) y #23 (clave por cotización).
> - H6 (tools de Operar al modelo): por diseño ningún agente ve tools de belo; solo el servidor habla con belo (`src/belo.rs`).
> - H7 (texto de terceros como `user`): hecho en #21 (el historial solo lleva texto fijo, `lib.rs::decide`).
> - H8 (tasa simulada): #23 relee la tasa al aprobar y no confirma si belo cotiza otro monto (`BeloWallet::quote`).
> - H9 (Mutex durante el chat): hecho en #21 (nada de red con el estado tomado).

Solo diagnóstico, sin cambios de código. Ordenado por severidad.

## 1. Hallazgos

| # | Sev | Evidencia | Problema |
|---|---|---|---|
| H1 | Crítica | `src/main.rs:152` | El servidor escucha en `0.0.0.0` y no tiene autenticación. Cualquiera en el wifi de la hackathon puede hacer `POST /api/proposals/{id}/approve`, `POST /api/rules` (sacar la pausa, subir el presupuesto) o `/api/chat`. Con "Operar" eso es plata real. |
| H2 | Alta | `src/main.rs:109-118` | Al aprobar se ejecuta la propuesta guardada **sin volver a evaluarla**: no revisa la pausa, el saldo ni cuánto tiempo pasó. Si pausás al agente y después aprobás, compra igual. Con belo real, la cotización vence a los 15 min y el precio puede ser viejo. |
| H3 | Alta | `src/agent.rs:158`, `src/policy.rs:38` | El presupuesto solo cuenta `spent`, no lo que está pendiente. Dos pendientes que entran por separado pasan el presupuesto juntos (H2 no lo frena). Con belo real el cobro es asíncrono: una compra "Auto" esperando el código por correo no cuenta, así que varias Auto seguidas superan el presupuesto. |
| H4 | Alta | `src/agent.rs:140-142` | `buyerTotal` se acepta si es ≤0 (`as_i64`). Un precio negativo da `Auto` y `charge` de un negativo **suma** saldo y baja `spent`. Además `quantity as u32` (`:121`) trunca valores grandes. |
| H5 | Media | `src/agent.rs:118-173` | No hay idempotencia: si el modelo repite `propose_purchase` (loop de 10 pasos, `:45`) o la persona repite el pedido, se cobra dos veces en Auto. `next_id` vuelve a 0 al reiniciar (`main.rs:139`), así que los ids de pago se repiten entre corridas. |
| H6 | Media (crítica con belo) | `src/agent.rs:16-39` | Hoy el modelo no tiene tools que muevan plata, y está bien. El riesgo es conectar el MCP de belo exponiendo sus tools de "Operar" (transferir, convertir, pix) al modelo. Ahí destino y monto los decidiría el modelo, y texto de terceros podría desviarlos (nombre de evento de FreeTicket en `freeticket.rs:37`, contactos o movimientos de belo). |
| H7 | Media | `src/main.rs:125` | La nota del panel entra al historial con rol `user` y contiene `event_name`, que es texto de FreeTicket. Así un texto de terceros llega con la autoridad del usuario. |
| H8 | Media | `src/belo.rs:13`, `main.rs:131` | Las reglas se evalúan con una tasa simulada (`COP_PER_USD`). La cotización real de belo trae su propia tasa y comisión. Si no se compara, se cobra más de lo que evaluaron las reglas y de lo que se le mostró a la persona. |
| H9 | Baja | `src/main.rs:102` | El chat mantiene el Mutex global durante toda la llamada a Claude. Si el agente espera 15 min la aprobación de belo, el panel (aprobar o pausar) queda bloqueado, y el kill switch también. |

Lo que está bien: el precio sale de FreeTicket y no del modelo (`agent.rs:124-142`). Se redondea hacia arriba (`belo.rs:13`). Las reglas son puras y tienen tests. La UI escapa el HTML (`static/index.html:92-98`). Se saca de `pending` antes de ejecutar, así que no hay doble aprobación (`main.rs:116`).

## 2. Recomendación priorizada

**Antes de la demo (fixes mínimos, testeables, ~40 líneas):**
1. **H1:** bindear `127.0.0.1` en `main.rs:152` (1 línea).
2. **H4:** en `agent.rs` rechazar `unit <= 0` y usar `u32::try_from(qty)`. En `policy::evaluate` rechazar `amount <= 0`, con un test.
3. **H2:** en `decide`, antes de `execute`, volver a correr `policy::evaluate` y rechazar si da `Reject` (pausa o saldo). Agregar `created_at` a `Proposal` y rechazar si tiene más de 15 min. Test: pausado + aprobar → no cobra.
4. **H3:** pasarle a `evaluate` `committed = spent + Σ pending + Σ en_vuelo` en lugar de `spent`. Test: dos pendientes de 60 con presupuesto 100 → la segunda pide aprobación.
5. **H5:** si ya hay una propuesta igual (slug, ticket_type_id, qty) pendiente o ejecutada en los últimos 10 min → `NeedsApproval("Parece repetida")`.

**Al conectar belo (diseño, sin features extra):**
- **H6:** el modelo **nunca** ve las tools de Operar del MCP. El servidor las llama desde `execute` con un **destino fijo de configuración** (allowlist de 1) y el monto que aprobaron las reglas. Al modelo, como mucho, le dejamos Consultar (saldo).
- **H8:** antes de mostrar el link de belo, comparar la cotización con la propuesta (destino, moneda, monto + comisión ≤ `total_cents`). Si no coincide, se rechaza y no se muestra el link. Lo que se registra es el monto cotizado, no el simulado.
- Estados: `pendiente → cotizada(quote_id, vence) → confirmada | vencida`. `spent` sube solo cuando está **confirmada**. Si venció, hace falta una cotización nueva, que se vuelve a evaluar (H2). `quote_id`/`proposal.id` sirve como clave de idempotencia.
- **H9:** esperar la confirmación de belo en una tarea aparte (`tokio::spawn` + polling) **sin** mantener el lock. La pausa cancela las cotizaciones en vuelo.
- La aprobación por correo de belo es un segundo control humano: la persona aprueba siempre, aunque la compra sea "Auto". La "Auto" de nuestras reglas pasa a significar "no pide aprobación en el panel". Hay que contarlo así en el pitch.
- **H7:** mandar la nota del panel como `[Panel, dato del sistema]` y no repetir texto de terceros adentro, o meterlo entre comillas como dato.
- Datos personales: los contactos y movimientos de belo no van al modelo salvo que haga falta. Van a la API de Anthropic.
- Revocar: quitar el conector deja 15 min de acceso, así que la pausa tiene que ser del servidor (ya lo es; falta H2).

## 3. Qué necesito

- **belo-mcp-integrator (pendiente, requiere OAuth):** los nombres y schemas exactos de las tools de Operar. Si la cotización devuelve `quote_id`, comisión, tasa y vencimiento. Cómo nos enteramos de la confirmación (polling o evento). Si el MCP acepta clave de idempotencia. Si "Operar" se puede pedir por tool o es todo junto. Y sobre todo: **cuál es el destino real** para pagar una entrada de FreeTicket (COP/MercadoPago) con plata de belo.
- **rust-agent-engineer:** implementar los fixes 1–5 con sus tests, y la espera asíncrona sin lock (H9).
- **hackathon-demo-lead:** demo con montos chicos y un destino propio. Mostrar en vivo el link de belo y compararlo con la propuesta. Tener un plan B con la billetera simulada detrás de un flag.
- **La persona:** confirmar que su mail está dado de alta en belo. Decir qué destino se usa en la demo y cuál es el monto máximo real. Dar el OK para tildar "Operar" solo durante la demo y quitar el conector al terminar.
