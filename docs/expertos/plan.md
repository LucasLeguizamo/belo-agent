# Plan consolidado: de belo simulado a belo real (27-nov-2026)

Fuente: los cuatro reportes de `docs/expertos/`. Los cuatro coinciden en los puntos 1 a 3.

## Bloque A: arreglos sin belo (ya se pueden hacer)

1. **Servidor solo en `127.0.0.1`** (`main.rs:152`). Hoy escucha en `0.0.0.0` sin auth: en el wifi de la hackathon cualquiera aprueba compras.
2. **Soltar el Mutex entre llamadas a Claude** (`main.rs:102`). Sin esto la espera de belo bloquea el panel.
3. **Aprobar vuelve a evaluar las reglas**: pausa, saldo y vencimiento (`main.rs:109-118`).
4. **El presupuesto cuenta pendientes y cobros en vuelo** (`policy.rs:38`).
5. **Rechazar `buyerTotal <= 0` y cantidades truncadas** (`agent.rs:121,140`). Dedupe por `proposal.id`.
6. **Panel con polling** y cuenta regresiva de 15 min.

## Bloque B: belo real (necesita el login de la persona)

7. Un trait `Wallet` async (`balance`, `quote`, `status`) con dos implementaciones: `SimWallet` como fallback y para tests, y `BeloWallet`. Se elige con `BELO_MODE=sim|real`.
8. Un estado `AwaitingBelo(Quote)`: `spent` sube **solo** cuando la operación queda en Confirmed. Una cotización viva por propuesta. Si vence, se recotiza una vez.
9. **El modelo nunca ve las tools de Operar.** El servidor cotiza con un destino fijo de config y compara monto + comisión, destino y moneda contra la propuesta antes de mostrar el link.
10. Cliente MCP: `rmcp` 3.12 (streamable-http + auth, Rust 1.88, reqwest 0.13), con el callback OAuth en el mismo axum.
11. Pago de la entrada en COP. Demo: una transferencia de ≈1 USDC a un belotag "caja FreeTicket" fijo y después `POST /api/public/orders`. En producción, FreeTicket acepta USDC en belo y concilia.

## Bloqueantes de la persona

- `/.well-known/*` y `/mcp` de belo devuelven **403 de Cloudflare** desde esta red (BOG). Probar en otra red y avisar al equipo de belo.
- Conectar el MCP con "Operar" tildado y pasar `tools/list` (nombres y esquemas).
- Un belotag de destino del equipo y el monto de la demo.
- Preguntar a belo cómo se entera el agente de la confirmación (¿tool de estado o notificación?) y si hay monto mínimo.

## Demo

El guion de 3 minutos y el plan B por paso están en `hackathon-demo-lead.md`. Si hay 403, 429 o falla el login, se usa `BELO_MODE=sim`, y conviene tener grabado un video de respaldo.
