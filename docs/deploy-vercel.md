# Deploy en Vercel (lo hacés vos)

Nada de esto lo ejecuta el repo: crea recursos en tu cuenta. El código ya queda listo (`vercel.json`, `api/axum.rs`, `public/`).

1. **Vincular el proyecto** (crea el proyecto en tu equipo):
   ```bash
   vercel link --scope <tu-equipo>
   ```
2. **Upstash Redis**: en el Marketplace de Vercel agregá *Upstash Redis* y conectalo al proyecto. Define `KV_REST_API_URL` y `KV_REST_API_TOKEN` (también sirven `UPSTASH_REDIS_REST_URL`/`_TOKEN`). Sin esto el estado vive en memoria y se pierde entre invocaciones.
3. **Variables de entorno** (Production, y Preview si querés):
   | Variable | Para qué |
   |---|---|
   | `ADMIN_TOKEN` | **Obligatoria.** Sin ella el panel responde 503. Generá una larga: `openssl rand -hex 24`. |
   | `AGENT_TOKENS` | `Grok:<token>,Claude Desktop:<token>` (nombre:token). Cada token: 24+ caracteres, único y distinto de `ADMIN_TOKEN`; si no, el servicio no arranca. Sin tokens, nadie entra por `/mcp`. |
   | `ANTHROPIC_API_KEY` | Solo para el chat del panel. |
   | `BELO_MODE` | `sim` (default) o `real`. |
   | `BELO_DESTINATION` | Destino fijo del pago (con `real`: el belotag que cobra). |
   | `BELO_TOKEN_KEY` | Solo con `real`: clave para cifrar el token de belo en Upstash. `openssl rand -base64 32`. Si cambia, hay que volver a conectar belo. |
   | `BELO_DESTINATION_TYPE`, `BELO_CURRENCY` | Opcionales con `real` (default `BELOTAG`, `USDC`). |
   | `FT_API_KEY`, `FT_BUYER_NAME`, `FT_BUYER_EMAIL` | Solo con `real`: emiten la entrada real en FreeTicket cuando belo confirma el pago. Sin ellas la orden queda simulada. |
   | `FT_WORKSPACE_ID`, `FT_API_URL` | Opcionales (workspace del organizador; default `https://admin.appfreeticket.com`). |
   | `COP_PER_USD`, `FREETICKET_API`, `SIM_INCOME_USD` | Opcionales. |
   ```bash
   vercel env add ADMIN_TOKEN production
   ```
4. **Deploy**:
   ```bash
   vercel deploy --prod
   ```
   El runtime de Rust en Vercel está en beta; el primer build compila en frío y tarda.
5. **Prueba rápida** (reemplazá `$URL` y los tokens):
   ```bash
   URL=https://<tu-proyecto>.vercel.app
   curl -s -o /dev/null -w '%{http_code}\n' $URL/api/state                          # 401
   curl -s $URL/api/state -H "authorization: Bearer $ADMIN_TOKEN" | head -c 200
   curl -s -o /dev/null -w '%{http_code}\n' -X POST $URL/mcp -d '{}'                # 401
   curl -s $URL/mcp -H "authorization: Bearer $AGENT_TOKEN" -H 'content-type: application/json' \
     -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
   ```
   Abrí `$URL` en el navegador: el panel pide el `ADMIN_TOKEN` una vez y lo cambia por una cookie HttpOnly (12 h); la página nunca lo guarda.

## belo real (una sola vez)

Con `BELO_MODE=real`, en el panel tocá **Conectar belo**: te lleva al login de belo (Google o código por correo). Tildá **Operar** además de **Consultar**. Al volver, el token queda cifrado en Upstash y se renueva solo.

Cada compra que pasa las reglas pide una cotización en belo (preview → confirm sin esperar). El último paso es tuyo: aprobás en la app de belo o en el link con el código que te llega por correo. El panel se entera solo (consulta el estado cada ~5 s). Si belo responde algo que no sabemos leer, la compra queda **a revisar**: el monto sigue reservado hasta que belo diga `success` o `failed`.

Pago de prueba: ~1 USDC a un belotag del equipo. La orden de FreeTicket queda simulada (pago real, orden simulada).

Después, conectá agentes con [conectar-agentes.md](conectar-agentes.md).

Notas: la función usa el timeout por defecto de Vercel (300 s), suficiente para el chat del panel (varias llamadas a Claude). Si el estado en Upstash está ocupado más de ~5 s, la operación responde error y se reintenta.
