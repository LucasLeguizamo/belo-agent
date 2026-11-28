# Plan consolidado (actualizado 27-nov-2026)

El producto giró: ya no es "un agente de compras sobre belo" sino una **capa de reglas y control humano agnóstica** entre cualquier agente (Claude, Grok, Gemini, ChatGPT, Instinct…) y la plata en belo. Los agentes se conectan a un MCP propio (`POST /mcp`) y solo pueden proponer y consultar. PRD: #3.

Los reportes de esta carpeta son el diagnóstico previo; cada uno abre con el estado de sus hallazgos.

## Bloque A: arreglos sin belo — hecho

Servidor en `127.0.0.1`, lock libre durante la red, aprobar re-evalúa reglas, presupuesto cuenta pendientes, montos y cantidades validados, dedupe, panel con polling y cuenta regresiva. PR #1 y #21 (re-aplicación de #2).

## Endurecimiento — PR #22

CI (#16), validación de tokens (#12), clave exec si falla la carga (#13), panel con CSP y cookie HttpOnly (#14), topes por agente, rate limit y poda del estado (#11).

## Bloque B: belo real — PR #23

- Billetera async con belo falso para tests (#7).
- `BELO_MODE=real`: cliente MCP de belo, OAuth con registro dinámico + PKCE, token cifrado en Upstash (#8).
- Relee precio y tasa al aprobar (#10).
- Reconciliación con estado "a revisar" (#9).

## Lo que falta (necesita a la persona)

- Deploy en Vercel + Upstash (#4).
- Belotag destino y monto de la prueba (#5); prueba manual de ~1 USDC confirmada con el código (cierra #8).
- Grok: ¿bearer estático u OAuth en el conector? (#15).
- Smoke e2e con Claude y Grok contra el mismo `/mcp` (#17) y guion de 3 min con plan B (#18).

## Demo

Si hay 403, 429 o falla el login de belo: `BELO_MODE=sim`. Guion en #18 y en `hackathon-demo-lead.md`.
