# Rust agent engineer: diagnóstico para pasar a belo real

> **Reporte histórico.** Las referencias `archivo:línea` son del código del commit [`8a759d7`](https://github.com/LucasLeguizamo/belo-agent/tree/8a759d7), antes de la capa de reglas. Ese código ya no existe así: `src/main.rs` pasó a `src/lib.rs` (router), `src/engine.rs` (núcleo), `src/mcp.rs`, `src/store.rs` y `src/belo_real.rs`. El producto giró a **capa de reglas agnóstica** (MCP propio para cualquier agente), ver PRD #3 y [plan.md](plan.md).
>
> Estado: lock liberado durante la red (#21), estados `AwaitingBelo`/`Review` y reserva de presupuesto (#21, #23), espera sin `tokio::spawn` (se resuelve al leer, apto para serverless). Se descartó `rmcp`: el cliente MCP y OAuth van a mano en `src/belo_real.rs`.

Estado: `cargo test` da 3/3 ok (rustc 1.96). No corrí nada contra belo ni contra Claude: no hay OAuth ni `ANTHROPIC_API_KEY`.

## 1. Hallazgos

1. **El lock global queda tomado durante todo el chat.** `main.rs:102` toma `c.st.lock()` y lo sostiene durante `agent::chat`, que hace hasta 10 llamadas HTTP (`agent.rs:45-57`). Mientras tanto, `decide` (`main.rs:110`) y `state` (`main.rs:76`) quedan esperando. Con belo, la confirmación llega después y desde afuera, así que no puede esperar a que se libere ese lock.
2. **Hoy hay un solo paso de pago y belo tiene dos.** `execute` es síncrona (`agent.rs:177`) y da la compra por hecha al instante: descuenta saldo (`belo.rs:17-23`) y suma a `spent_cents` (`agent.rs:186`). En belo, la llamada solo devuelve una cotización y un link. La plata se mueve cuando la persona confirma con el código del correo, y el link vence a los 15 minutos (`docs/belo-mcp.md:7`). Si sumamos el gasto en la cotización, contamos plata que capaz nunca se movió. Si lo sumamos recién al confirmar, dos cotizaciones abiertas a la vez pueden pasarse del presupuesto.
3. **Saldo y tasa vienen del estado simulado.** `policy::evaluate` recibe `st.wallet.usdc_cents` (`agent.rs:158`) y la tasa sale de `COP_PER_USD` (`main.rs:131`). Con belo real, el saldo hay que leerlo con la tool de consulta justo antes de evaluar, igual que el precio (`agent.rs:124`).
4. **`policy.rs` no cambia.** Es pura y tiene tests (`policy.rs:20`). En `Auto`, ahora se genera la cotización en belo en vez de cobrar; la aprobación del panel se mantiene para lo que supera el límite. Quedan dos controles humanos: el del panel y el código de belo.
5. **El panel no se actualiza solo.** `static/index.html:101` solo refresca después de una acción (`:115`, `:126`). La confirmación en belo no aparecería en pantalla.
6. **Ya existe la vía para avisarle al agente.** `main.rs:125` agrega un mensaje `[Panel] …` al historial y el modelo lo lee en el turno siguiente. Sirve igual para un aviso `[belo] confirmada/vencida`.
7. **Sin idempotencia.** `next_id` (`agent.rs:144`) vive en memoria. Un reintento por 429 o un doble clic en "Aprobar" pueden generar dos cotizaciones para la misma compra.

## 2. Recomendación (en orden)

1. **Cliente MCP: usar `rmcp` (3.12.0) con las features `client`, `transport-streamable-http-client-reqwest` y `auth`.** Justificación: resuelve el registro dinámico, PKCE, el refresh del token, el `Mcp-Session-Id` y el parseo de SSE, que a mano serían más de 200 líneas con riesgo de errores. Costos: pide Rust 1.88 o posterior (hay que actualizar el 1.85 del README) y trae `reqwest 0.13` además del 0.12 que ya usamos, o sea dos versiones compiladas. Lo dejamos así o subimos la nuestra a 0.13, que es un cambio de una línea. **No** conviene el conector MCP de la Messages API (`mcp_servers`): el modelo llamaría a las tools de belo directamente y se saltearía `policy.rs`. El agente sigue viendo solo nuestras 4 tools y el servidor es el único que habla con belo.
2. **OAuth dentro del mismo axum.** Agregar `GET /belo/login`, que redirige a belo, y `GET /belo/callback`, que guarda el token en `AppState`. Si falta el token, todo sigue en modo simulado, así la demo funciona aunque belo falle.
3. **Liberar el lock en el chat.** Tomar el lock, clonar `history` y soltarlo. Después llamar a Claude sin lock y volver a tomarlo solo para cada tool y para guardar el historial. `run_tool` pasa a recibir `&Ctx` en lugar de `&mut AppState`. Es un diff chico en `agent.rs` y `main.rs:101-107`.
4. **Esperar la aprobación de belo sin bloquear.** `Proposal` suma un estado: `Pending`, después `AwaitingBelo{link, expires_at}`, y al final `Done` o `Expired`. Al cotizar, el tool result devuelve enseguida "PENDIENTE en belo, abrí el link" y se reserva el monto en `reserved_cents`, que se suma a `spent` en `evaluate`. Después se lanza `tokio::spawn` con `tokio::time::timeout(15 min)` que consulta belo cada 5 s. Al confirmar: pasa a `spent`, deja una explicación en `log` y agrega el aviso `[belo] …` al historial. Al vencer: libera la reserva y deja la explicación. El panel suma `setInterval(refresh, 3000)`, una línea. Tests: el cambio de estado de reserva a gasto o liberación, con un fake del cliente.
5. **Idempotencia y 429.** La clave de cada compra es `proposal.id`. `decide` solo acepta pasar de `Pending` a `AwaitingBelo` una vez. Ante un 429, se reintenta una sola vez después de 60 s, y si vuelve a fallar se informa el error, nunca se inventa un resultado.

## 3. Qué necesito

- **belo-mcp-integrator / la persona (con OAuth hecho):** el resultado de `tools/list` (nombres y schemas de saldo, cotización y transferencia), cómo se ve la respuesta de una cotización (id, link, vencimiento) y, sobre todo, **cómo "se entera solo" el agente**: si hay una tool de estado para consultar, una notificación SSE o si el resultado de la tool queda abierto hasta que se confirma. De eso depende si la tarea en segundo plano del punto 4 consulta cada tantos segundos o escucha un stream. También necesito saber si el token de registro dinámico acepta `http://localhost:8787/belo/callback` como redirect.
- **belo-mcp-integrator:** cómo se liquida el pago en COP con FreeTicket. Define a qué destino apunta la cotización: ¿un CVU o alias del organizador, o una conversión?
- **agent-money-safety:** que valide el modelo de reserva, el doble control humano y que destino y monto salgan del servidor, nunca del modelo.
- **hackathon-demo-lead:** si en la demo mostramos el modo simulado como respaldo ante un 429 o un login caído.
