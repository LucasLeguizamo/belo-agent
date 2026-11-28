# Demo lead: diagnóstico para pasar a belo real (27/11)

> **Reporte histórico.** Las referencias `archivo:línea` son del código del commit [`8a759d7`](https://github.com/LucasLeguizamo/belo-agent/tree/8a759d7), antes de la capa de reglas. Ese código ya no existe así: `src/main.rs` pasó a `src/lib.rs` (router), `src/engine.rs` (núcleo), `src/mcp.rs`, `src/store.rs` y `src/belo_real.rs`. El producto giró a **capa de reglas agnóstica** (MCP propio para cualquier agente), ver PRD #3 y [plan.md](plan.md).
>
> Estado: el panel se refresca solo (#21), la aprobación pasa en belo con código (#23) y la orden de FreeTicket sigue simulada ("pago real, orden simulada"). El guion nuevo con dos agentes es el issue #18.

## 1. Hallazgos

- **El momento clave de la demo hoy no existe.** La aprobación es un botón en nuestro panel (`src/main.rs:109-118`, `static/index.html:95`) y el cobro es una resta en memoria (`src/belo.rs:17-23`). Con belo real la aprobación pasa en belo, con el código que llega por correo (`docs/belo-mcp.md:7`). Ese es el momento que el jurado tiene que ver.
- **Hay dos aprobaciones posibles y el guion tiene que dejarlas claras.** Las reglas (`src/policy.rs:20-54`) deciden si el agente *puede* pedir la cotización. Belo siempre pide el código, aunque la compra sea "automática" para nuestras reglas. Propuesta de relato: "las reglas filtran, belo confirma".
- **La entrada no se puede pagar directo con belo.** FreeTicket cobra en COP (MercadoPago). Belo transfiere a belotag/mail, CVU/alias, cripto o pix (`docs/belo-mcp.md:8`). La orden sigue simulada (`src/agent.rs:187`, `FT-SIM-`). El README ya dice "simulado" (`README.md:24`), pero hay que actualizarlo: el pago a belo pasa a ser real y la orden sigue simulada.
- **El chat bloquea todo mientras espera.** `chat` toma el Mutex global durante todo el loop (`src/main.rs:102`). Si el agente espera la confirmación de belo dentro de ese loop, el panel se congela. Además el panel no se refresca solo: no tiene `setInterval` (`static/index.html:101,126`), así que "el agente se entera solo" no se va a *ver*.
- **La tasa es inventada.** `COP_PER_USD=4000` (`src/main.rs:131`, `.env.example`) y el texto dice "tasa simulada" (`src/agent.rs:189`). Con belo real hay que mostrar el monto y la comisión de la cotización de belo.
- **Las pendientes no vencen y el link de belo sí, a los 15 min** (`docs/belo-mcp.md:7`). Una propuesta aprobada tarde va a fallar en vivo.
- **El guion actual dura 2 min, no tiene paso de belo ni plan B** (`README.md:62-68`). Los tests pasan (`cargo test`: 3 ok).

## 2. Recomendación (en orden)

1. **Modo doble con un switch `BELO_MODE=sim|real`.** El simulado sigue siendo el plan B y se activa con una variable, sin recompilar. *(rust-agent-engineer)*
2. **Pago real mínimo:** transferencia de 1 USD (o lo mínimo que acepte belo) a un belotag de prueba del equipo, que representa a "la boletería". Al jurado se le dice tal cual: "el pago en belo es real; la orden en FreeTicket es simulada".
3. **Espera asíncrona:** después de pedir la cotización, el chat responde "te mandé el link de belo" y suelta el lock. Una tarea aparte consulta movimientos hasta ver la confirmación y escribe en "Qué hizo el agente". El panel hace polling cada 2 s.
4. **Vencimiento visible:** la pendiente muestra cuenta regresiva de 15 min; si vence, un botón dice "pedir nueva cotización".
5. Actualizar README (qué es real, guion de 3 min) cuando 1-3 estén.

## 3. Guion de 3 minutos y plan B

| Tiempo | Qué se muestra | Si falla | Plan B |
|---|---|---|---|
| 0:00-0:20 | Problema: USDC en belo, show en COP, miedo a que el agente se pase. | — | — |
| 0:20-0:40 | Reglas en el panel: 100 USD/mes, sola hasta 30, máx. 4, pausa. | — | — |
| 0:40-1:10 | "¿Qué hay de comedia en Bogotá?": catálogo real de FreeTicket. | Wifi o FreeTicket caídos | Hotspot del celular. Si sigue caído, captura grabada del paso. |
| 1:10-2:10 | **Momento clave:** "Comprá 1 general". Las reglas aprueban → link de belo → código por correo → confirmar → el agente sigue solo y explica destino, monto y comisión. | Login OAuth / "No pudimos iniciar sesión" | Login hecho **antes** de subir, con el mail ya dado de alta. Cuenta de respaldo conectada. |
| | | 429 (red compartida) | Esperar 1 min mientras se muestra el paso 4. Si vuelve a pasar: `BELO_MODE=sim` y decirlo en voz alta. |
| | | Link vencido (15 min) / el correo no llega | Pedir nueva cotización (botón). Si no llega: video de 30 s grabado hoy del flujo real. |
| 2:10-2:40 | "Comprá 4": supera 30 USD → pendiente → la persona decide. Pausa → rechazo explicado. | Claude lento o con error | Respuestas ya cargadas en una segunda pestaña; el paso de reglas no depende del modelo. |
| 2:40-3:00 | Cierre: "el modelo propone, las reglas deciden, la persona confirma en belo". Qué es real y qué simulado. | — | — |

En vivo usar montos chicos. Llevar el saldo de belo cargado de antes y grabar hoy el video del paso 1:10-2:10 contra belo real.

## 4. Qué necesito

- **belo-mcp-integrator:** nombres y parámetros reales de las tools (cotizar transferencia, confirmar, movimientos) y el monto mínimo. **Pendiente: sin login no pude listarlas.** También si el agente se entera solo por push o tiene que consultar movimientos.
- **rust-agent-engineer:** cliente MCP + OAuth desde Rust (o vía proxy), lock liberado durante la espera, `BELO_MODE`, polling del panel.
- **agent-money-safety:** que una aprobación tardía en el panel vuelva a pasar por `policy::evaluate` (hoy `src/main.rs:118` ejecuta sin volver a evaluar) y que el destino del pago sea fijo, no elegido por el modelo.
- **La persona:** mail dado de alta en belo, login OAuth con "Operar" tildado, un belotag destino, saldo chico cargado y grabar el video de respaldo.
